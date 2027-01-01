//! Background preference hydration and persistence. Frontend selection lives in
//! [`crate::selection`]; the worker exchanges bounded values, never signals.
//!
//! The worker opens nothing itself: the client injects the opener of the real
//! `ClientPreferenceStore` (profile, namespace, import and remote registry are
//! its bootstrap), and this worker wraps that store in the one
//! `ClientPreferenceCoordinator`, the only physical preference writer.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use morino_api::{BackendId, WorkspaceKey};
use morino_client_store::{
    ClientFlushReceipt, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
    ClientPreferenceStore, ClientPreferences, PersistenceEvent,
};
use morino_domain::settings::{
    file_tree::FileTreePreferences, fonts::FontPreferences, material::MaterialPreferences,
    notifications::NotificationPreferences, shortcuts::ShortcutPatch, syntax::SyntaxThemePatch,
};
use tokio::{
    runtime::{Builder, Handle, Runtime},
    sync::{Notify, mpsc, watch::Receiver},
};

use crate::SettingsPreferences;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalNavigation {
    pub active_workspace: Option<WorkspaceKey>,
    pub available_backends: Vec<BackendId>,
}

/// How many explicit Flush receipts may be outstanding at once.
const MAX_PENDING_FLUSHES: usize = 8;

/// One persisted category. Receipts are routed by this identity, so a preset
/// write never clears appearance's unsaved state and the two syntax appearances
/// keep independent submissions and revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Appearance,
    Preset,
    Locale,
    Fonts,
    Materials,
    Notifications,
    SyntaxLight,
    SyntaxDark,
    Shortcuts,
}

impl Category {
    pub const ALL: [Self; 9] = [
        Self::Appearance,
        Self::Preset,
        Self::Locale,
        Self::Fonts,
        Self::Materials,
        Self::Notifications,
        Self::SyntaxLight,
        Self::SyntaxDark,
        Self::Shortcuts,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Appearance => 0,
            Self::Preset => 1,
            Self::Locale => 2,
            Self::Fonts => 3,
            Self::SyntaxLight => 4,
            Self::SyntaxDark => 5,
            Self::Materials => 6,
            Self::Shortcuts => 7,
            Self::Notifications => 8,
        }
    }
}

pub enum Update {
    /// Read-only local projection, before daemon access. Failure keeps the
    /// original bytes intact; it does not authorize a default document write.
    LocalLoaded(Result<SettingsPreferences, String>),
    Loaded(SettingsPreferences),
    /// Validated hydration after an earlier surface bootstrap failure; clears
    /// the prior surface error and adopts the loaded snapshot.
    Recovered(SettingsPreferences),
    Saved {
        category: Category,
        submission: u64,
        /// Revision the writer persisted (or failed to persist) for this patch.
        revision: u64,
        result: Result<(), String>,
    },
    Rejected {
        category: Category,
        submission: u64,
        error: String,
    },
    /// Outcome of an explicit Flush of one category's admitted revision.
    ///
    /// `revision` is the flushed revision on success and the flush target on
    /// failure, so the consumer can reject a failure that a newer persist already
    /// covered. `None` means the flush never began (refused for capacity or as a
    /// duplicate), so no revision exists to fence it and nothing was written.
    Flushed {
        category: Category,
        submission: u64,
        revision: Option<u64>,
        result: Result<(), String>,
    },
    /// Surface failure (worker bootstrap, validated document read). It is not a
    /// category result and must never be shown as one.
    Error(String),
}
enum Command {
    SaveFileTree(FileTreePreferences),
    SaveActiveWorkspace(WorkspaceKey),
    /// Appearance, preset and locale share the store's preference tuple, so every
    /// send carries the current full snapshot and its own category receipt.
    Save {
        category: Category,
        submission: u64,
        preferences: ClientPreferences,
    },
    SaveMaterials {
        submission: u64,
        materials: MaterialPreferences,
    },
    SaveNotifications {
        submission: u64,
        notifications: NotificationPreferences,
    },
    SaveShortcuts {
        submission: u64,
        patch: ShortcutPatch,
    },
    SaveFonts {
        submission: u64,
        fonts: FontPreferences,
    },
    SaveSyntaxTheme {
        category: Category,
        submission: u64,
        patch: SyntaxThemePatch,
    },
    Flush {
        category: Category,
        submission: u64,
    },
    FlushCheckpoint(std::sync::mpsc::Sender<Result<(), String>>),
}

struct RetryOpen {
    pending: AtomicBool,
    wake: Arc<Notify>,
}

enum StoreOpener {
    Once(Option<Box<dyn FnOnce() -> Result<ClientPreferenceStore, String> + Send>>),
    Retry(Option<Box<dyn FnMut() -> Result<ClientPreferenceStore, String> + Send>>),
}

/// Non-consuming hydration and layout admission on the existing sole writer.
/// A successful send is admission, not a durable save acknowledgement.
#[derive(Clone)]
pub struct LocalStateHandle {
    commands: mpsc::Sender<Command>,
    state: Arc<Mutex<LocalState>>,
    opened: Arc<AtomicBool>,
    retry: Option<Arc<RetryOpen>>,
}

#[derive(Default)]
struct LocalState {
    navigation: Option<LocalNavigation>,
    pending_revision: Option<u64>,
    file_tree: Option<FileTreePreferences>,
    error: Option<String>,
}

impl LocalStateHandle {
    /// Initial navigation snapshot, not evidence of subsequent save durability.
    pub fn navigation(&self) -> Option<LocalNavigation> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .navigation
            .clone()
    }

    /// Initial validated value or latest admitted explicit choice. This is not
    /// a durability receipt; error() reports the writer independently.
    pub fn file_tree(&self) -> Option<FileTreePreferences> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .file_tree
    }

    pub fn save_file_tree(&self, preferences: FileTreePreferences) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.file_tree.is_none() {
            return Err("file-tree preferences are not hydrated".into());
        }
        self.commands
            .try_send(Command::SaveFileTree(preferences))
            .map_err(|error| error.to_string())?;
        state.file_tree = Some(preferences);
        Ok(())
    }

    /// Save workspace selection without replacing the user's ordering.
    pub fn save_active_workspace(&self, key: WorkspaceKey) -> Result<(), String> {
        let navigation = self.navigation().ok_or("local state is not hydrated")?;
        if !navigation.available_backends.contains(&key.backend) {
            return Err("workspace backend is unavailable".into());
        }
        self.commands
            .try_send(Command::SaveActiveWorkspace(key))
            .map_err(|error| error.to_string())
    }

    /// Last write error, independent of appearance/settings result consumers.
    pub fn error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .error
            .clone()
    }

    /// Synchronously flush any already-admitted preference writes without
    /// retiring the worker (safe to call on Inactive/Background transitions).
    pub fn flush_blocking(&self, timeout: Duration) -> Result<(), String> {
        if !self.opened.load(Ordering::Acquire) {
            return Ok(());
        }
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.commands
            .try_send(Command::FlushCheckpoint(reply_tx))
            .map_err(|error| error.to_string())?;
        reply_rx
            .recv_timeout(timeout)
            .map_err(|_| "timed out waiting for client preference checkpoint flush".to_owned())?
    }

    /// Ask a retryable preference worker whose online store has not opened yet
    /// to re-run its opener. No-op once hydrated or for one-shot workers.
    pub fn retry_open(&self) {
        let Some(retry) = &self.retry else {
            return;
        };
        if self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .navigation
            .is_some()
        {
            return;
        }
        retry.pending.store(true, Ordering::Release);
        retry.wake.notify_one();
    }
}

type PreferenceCompletion = Arc<(Mutex<Option<Result<(), String>>>, Condvar)>;

/// Retained by the executable until its native event loop returns. Dropping a
/// window requests retirement; only `wait` proves its admitted writes completed.
#[derive(Clone)]
pub struct PreferenceShutdown {
    stop: Arc<AtomicBool>,
    opened: Arc<AtomicBool>,
    deadline: Arc<Mutex<Option<Instant>>>,
    wake: Arc<Notify>,
    completion: PreferenceCompletion,
}

impl PreferenceShutdown {
    fn begin(&self) -> Instant {
        let deadline = *self
            .deadline
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert_with(|| Instant::now() + Duration::from_secs(2));
        self.stop.store(true, Ordering::Release);
        self.wake.notify_one();
        deadline
    }

    /// Called after UI teardown, never from the native input callback. Repeated
    /// waits share the first absolute deadline and never retry a failed write.
    pub fn wait(&self) -> Result<(), String> {
        let deadline = self.begin();
        let (completion, wake) = &*self.completion;
        let mut result = completion.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(result) = &*result {
                return result.clone();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("Client preference shutdown timed out".into());
            }
            result = wake
                .wait_timeout(result, remaining)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Waits for admitted preference writes to persist before an OTA swap.
    /// A store that never completed bootstrap has no admitted writes to lose
    /// and must not block the client from installing a newer build.
    pub fn wait_for_install(&self) -> Result<(), String> {
        match self.wait() {
            Ok(()) => Ok(()),
            Err(_) if !self.opened.load(Ordering::Acquire) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

struct Completion {
    shutdown: PreferenceShutdown,
    result: Result<(), String>,
}
impl Drop for Completion {
    fn drop(&mut self) {
        let (result, wake) = &*self.shutdown.completion;
        *result.lock().unwrap_or_else(|p| p.into_inner()) = Some(self.result.clone());
        wake.notify_all();
    }
}

pub struct Preferences {
    local: LocalStateHandle,
    commands: mpsc::Sender<Command>,
    latest: Arc<Mutex<VecDeque<Update>>>,
    ui_wake: tokio::sync::watch::Sender<u64>,
    shutdown: PreferenceShutdown,
    activated: Arc<AtomicBool>,
}

fn standalone_runtime() -> Result<&'static Handle, String> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .thread_name("morino-settings-tasks")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(Runtime::handle)
        .map_err(Clone::clone)
}

impl Preferences {
    /// Start the worker. `open` runs off the async scheduler (connecting, import
    /// and registry validation can block) and yields the store the coordinator
    /// writes; its failure is a surface [`Update::Error`], not a category result.
    pub fn start(
        open: impl FnOnce() -> Result<ClientPreferenceStore, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_inner(
            standalone_runtime()?,
            None,
            StoreOpener::Once(Some(Box::new(open))),
        )
    }

    /// Read all client-global preferences on the worker before opening any
    /// daemon connection. The caller must apply `LocalLoaded` and explicitly
    /// activate the online phase once its local consumers have settled.
    pub fn start_with_local(
        load: impl FnOnce() -> Result<SettingsPreferences, String> + Send + 'static,
        open: impl FnOnce() -> Result<ClientPreferenceStore, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_with_local_on(standalone_runtime()?, load, open)
    }

    /// Use the host's shared background runtime (with timers enabled).
    pub fn start_with_local_on(
        runtime: &Handle,
        load: impl FnOnce() -> Result<SettingsPreferences, String> + Send + 'static,
        open: impl FnOnce() -> Result<ClientPreferenceStore, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_inner(
            runtime,
            Some(Box::new(load)),
            StoreOpener::Once(Some(Box::new(open))),
        )
    }

    /// Use the host's shared background runtime and allow explicit reopen
    /// retries via [`LocalStateHandle::retry_open`] after a bootstrap failure.
    pub fn start_with_local_retry_on(
        runtime: &Handle,
        load: impl FnOnce() -> Result<SettingsPreferences, String> + Send + 'static,
        open: impl FnMut() -> Result<ClientPreferenceStore, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_inner(
            runtime,
            Some(Box::new(load)),
            StoreOpener::Retry(Some(Box::new(open))),
        )
    }

    /// Release the online store opener. Idempotent; never performs IO here.
    pub fn activate(&self) {
        self.activated.store(true, Ordering::Release);
        self.shutdown.wake.notify_one();
    }

    fn start_inner(
        runtime: &Handle,
        load: Option<Box<dyn FnOnce() -> Result<SettingsPreferences, String> + Send>>,
        mut opener: StoreOpener,
    ) -> Result<Self, String> {
        let activated = Arc::new(AtomicBool::new(load.is_none()));
        let activation = activated.clone();
        let (commands, mut receiver) = mpsc::channel(8);
        let latest = Arc::new(Mutex::new(VecDeque::new()));
        let (ui_wake, _) = tokio::sync::watch::channel(0u64);
        let ui_notify = ui_wake.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let output = latest.clone();
        let stopped = stop.clone();
        let deadline = Arc::new(Mutex::new(None));
        let closing_deadline = deadline.clone();
        let opened_flag = Arc::new(AtomicBool::new(false));
        let shutdown = PreferenceShutdown {
            stop,
            opened: opened_flag.clone(),
            deadline,
            wake: Arc::new(Notify::new()),
            completion: Arc::new((Mutex::new(None), Condvar::new())),
        };
        let wake = shutdown.wake.clone();
        let retry_state = matches!(opener, StoreOpener::Retry(_)).then(|| {
            Arc::new(RetryOpen {
                pending: AtomicBool::new(false),
                wake: wake.clone(),
            })
        });
        let local = LocalStateHandle {
            commands: commands.clone(),
            state: Arc::new(Mutex::new(LocalState::default())),
            opened: opened_flag.clone(),
            retry: retry_state.clone(),
        };
        let local_output = local.state.clone();
        let completion = Completion {
            shutdown: shutdown.clone(),
            result: Err("Client preference task stopped without a persistence receipt".into()),
        };
        let blocking = runtime.clone();
        runtime.spawn(async move {
                let mut completion = completion;
                let publish = |update: Update| {
                    let mut updates = output.lock().unwrap_or_else(|p| p.into_inner());
                    // Keep category feedback independent without an unbounded UI mailbox.
                    updates.retain(|old| match (old, &update) {
                        (
                            Update::Saved {
                                category: a,
                                submission: sa,
                                ..
                            },
                            Update::Saved {
                                category: b,
                                submission: sb,
                                ..
                            },
                        )
                        | (
                            Update::Rejected {
                                category: a,
                                submission: sa,
                                ..
                            },
                            Update::Rejected {
                                category: b,
                                submission: sb,
                                ..
                            },
                        )
                        | (
                            Update::Flushed {
                                category: a,
                                submission: sa,
                                ..
                            },
                            Update::Flushed {
                                category: b,
                                submission: sb,
                                ..
                            },
                        ) => {
                            // Another category never erases this one's result. Within one
                            // category the newer choice owns the mailbox, so the larger
                            // submission survives instead of whichever arrived last; the
                            // delivered terminal is what releases that choice's in-flight
                            // latch.
                            a != b || sa > sb
                        }
                        _ => std::mem::discriminant(old) != std::mem::discriminant(&update),
                    });
                    updates.push_back(update);
                    ui_notify.send_modify(|seq| *seq = seq.wrapping_add(1));
                };
                if let Some(load) = load {
                    let result = blocking.spawn_blocking(load).await
                        .unwrap_or_else(|error| Err(error.to_string()));
                    publish(Update::LocalLoaded(result));
                    // Mailbox consumption alone is not application: the UI
                    // acknowledges only after its reactive projections settle.
                    while !activation.load(Ordering::Acquire) && !stopped.load(Ordering::Acquire) {
                        wake.notified().await;
                    }
                    if stopped.load(Ordering::Acquire) {
                        completion.result = Ok(());
                        return;
                    }
                }
                let mut recovered = false;
                let (store, backend, document) = loop {
                    if let Some(retry) = &retry_state {
                        retry.pending.store(false, Ordering::Release);
                    }
                    let opened = match &mut opener {
                        StoreOpener::Once(once) => {
                            let open = once.take().expect("one-shot opener runs once");
                            blocking
                                .spawn_blocking(move || {
                                    let store = open()?;
                                    let backend =
                                        store.backend_id().map_err(|error| error.to_string())?;
                                    let document =
                                        store.load_document().map_err(|error| error.to_string())?;
                                    Ok((store, backend, document))
                                })
                                .await
                                .unwrap_or_else(|error| Err(error.to_string()))
                        }
                        StoreOpener::Retry(slot) => {
                            let mut open = slot.take().expect("retryable opener available");
                            let joined = blocking
                                .spawn_blocking(move || {
                                    let result = (|| {
                                        let store = open()?;
                                        let backend = store
                                            .backend_id()
                                            .map_err(|error| error.to_string())?;
                                        let document = store
                                            .load_document()
                                            .map_err(|error| error.to_string())?;
                                        Ok((store, backend, document))
                                    })();
                                    (open, result)
                                })
                                .await;
                            match joined {
                                Ok((open, result)) => {
                                    *slot = Some(open);
                                    result
                                }
                                Err(error) => Err(error.to_string()),
                            }
                        }
                    };
                    match opened {
                        Ok(opened) => break opened,
                        Err(error) => {
                            recovered = true;
                            local_output
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .error = Some(error.clone());
                            completion.result = Err(error.clone());
                            publish(Update::Error(error));
                            let Some(retry) = &retry_state else {
                                return;
                            };
                            if !matches!(&opener, StoreOpener::Retry(Some(_))) {
                                return;
                            }
                            while !retry.pending.swap(false, Ordering::AcqRel) {
                                if stopped.load(Ordering::Acquire) {
                                    return;
                                }
                                wake.notified().await;
                            }
                        }
                    }
                };
                opened_flag.store(true, Ordering::Release);
                completion.result =
                    Err("Client preference task stopped without a persistence receipt".into());
                {
                    let mut local = local_output.lock().unwrap_or_else(|p| p.into_inner());
                    local.file_tree = Some(document.file_tree);
                    local.navigation = Some(LocalNavigation {
                        active_workspace: document.active_workspace,
                        available_backends: document
                            .backends
                            .into_iter()
                            .map(|entry| entry.backend_id)
                            .collect(),
                    });
                    local.error = None;
                }
                let snapshot = SettingsPreferences {
                    appearance: document.appearance,
                    theme_preset: document.theme_preset,
                    theme_intensity: document.theme_intensity,
                    locale_override: document.locale_override,
                    fonts: document.fonts,
                    shortcuts: document.shortcuts,
                    materials: document.materials,
                    notifications: document.notifications,
                    syntax: document.syntax_themes,
                };
                publish(if recovered {
                    Update::Recovered(snapshot)
                } else {
                    Update::Loaded(snapshot)
                });
                // Do not overwrite hydration with later events before the UI consumes it.
                while !output.lock().unwrap_or_else(|p| p.into_inner()).is_empty()
                    && !stopped.load(Ordering::Acquire)
                {
                    wake.notified().await;
                }
                let mut writer = ClientPreferenceCoordinator::new_on(store, &blocking);
                let mut writer_wake = writer.subscribe_wake();
                // Separate category evidence survives coordinator coalescing. A persisted
                // revision covers every earlier patch of its own category still in that
                // batch, and no other category's receipt.
                let mut pending: [Option<(u64, u64)>; Category::ALL.len()] =
                    [None; Category::ALL.len()];
                // Each explicit Flush keeps its own receipt, bounded so a UI fault
                // cannot grow this queue without limit.
                let mut flushes: VecDeque<(Category, u64, ClientFlushReceipt)> = VecDeque::new();
                let mut checkpoint_flushes: VecDeque<(
                    std::sync::mpsc::Sender<Result<(), String>>,
                    ClientFlushReceipt,
                )> = VecDeque::new();
                let mut local_pending = false;
                loop {
                    if stopped.load(Ordering::Acquire) {
                        receiver.close();
                    }
                    let command = tokio::select! {
                        biased;
                        command = receiver.recv() => match command {
                            Some(command) => Some(command),
                            None => break,
                        },
                        _ = writer_wake.changed(), if pending.iter().any(Option::is_some) || !flushes.is_empty() || !checkpoint_flushes.is_empty() || local_pending => None,
                        _ = wake.notified() => None,
                    };
                    writer_wake.borrow_and_update();
                    match command {
                        Some(Command::SaveFileTree(preferences)) => {
                            let result = writer.schedule_file_tree(preferences);
                            let mut local = local_output.lock().unwrap_or_else(|p| p.into_inner());
                            match result {
                                Ok(revision) => local.pending_revision = Some(revision),
                                Err(error) => local.error = Some(error),
                            }
                        }
                        Some(Command::SaveActiveWorkspace(key)) => {
                            let result = if key.backend == backend {
                                writer.schedule_active_workspace(key)
                            } else {
                                Err("navigation backend identity mismatch".into())
                            };
                            let mut local = local_output.lock().unwrap_or_else(|p| p.into_inner());
                            match result {
                                Ok(revision) => local.pending_revision = Some(revision),
                                Err(error) => local.error = Some(error),
                            }
                        }
                        Some(Command::Save {
                            category,
                            submission,
                            preferences,
                        }) => match writer.schedule(preferences) {
                            Ok(revision) => {
                                pending[category.index()] = Some((revision, submission))
                            }
                            Err(error) => publish(Update::Rejected {
                                category,
                                submission,
                                error,
                            }),
                        },
                        Some(Command::SaveMaterials { submission, materials }) => {
                            match writer.schedule_materials(materials) {
                                Ok(revision) => {
                                    pending[Category::Materials.index()] = Some((revision, submission));
                                }
                                Err(error) => publish(Update::Rejected {
                                    category: Category::Materials,
                                    submission,
                                    error,
                                }),
                            }
                        }
                        Some(Command::SaveNotifications { submission, notifications }) => {
                            match writer.schedule_notifications(notifications) {
                                Ok(revision) => {
                                    pending[Category::Notifications.index()] =
                                        Some((revision, submission));
                                }
                                Err(error) => publish(Update::Rejected {
                                    category: Category::Notifications,
                                    submission,
                                    error,
                                }),
                            }
                        }
                        Some(Command::SaveShortcuts { submission, patch }) => {
                            match writer.schedule_shortcut_patch(patch) {
                                Ok(revision) => pending[Category::Shortcuts.index()] = Some((revision, submission)),
                                Err(error) => publish(Update::Rejected { category: Category::Shortcuts, submission, error }),
                            }
                        }
                        Some(Command::SaveFonts { submission, fonts }) => {
                            match writer.schedule_fonts(fonts) {
                                Ok(revision) => {
                                    pending[Category::Fonts.index()] = Some((revision, submission));
                                }
                                Err(error) => publish(Update::Rejected {
                                    category: Category::Fonts,
                                    submission,
                                    error,
                                }),
                            }
                        }
                        Some(Command::SaveSyntaxTheme {
                            category,
                            submission,
                            patch,
                        }) => match writer.schedule_syntax_theme(patch) {
                            Ok(revision) => {
                                pending[category.index()] = Some((revision, submission))
                            }
                            Err(error) => publish(Update::Rejected {
                                category,
                                submission,
                                error,
                            }),
                        },
                        Some(Command::Flush {
                            category,
                            submission,
                        }) => {
                            // Refuse before touching the coordinator: a refused request must
                            // not leave an untracked flush running in the original writer,
                            // and every begun flush keeps its own receipt holder.
                            if flushes.iter().any(|(queued, queued_submission, _)| {
                                *queued == category && *queued_submission == submission
                            }) {
                                publish(Update::Flushed {
                                    category,
                                    submission,
                                    revision: None,
                                    result: Err(
                                        "this preference revision is already being retried"
                                            .to_owned(),
                                    ),
                                });
                            } else if flushes.len() >= MAX_PENDING_FLUSHES {
                                publish(Update::Flushed {
                                    category,
                                    submission,
                                    revision: None,
                                    result: Err(
                                        "too many pending preference flushes to track".to_owned()
                                    ),
                                });
                            } else {
                                match writer.begin_flush() {
                                    Ok(receipt) => {
                                        flushes.push_back((category, submission, receipt));
                                    }
                                    Err(error) => publish(Update::Flushed {
                                        category,
                                        submission,
                                        revision: None,
                                        result: Err(error),
                                    }),
                                }
                            }
                        }
                        Some(Command::FlushCheckpoint(reply)) => match writer.begin_flush() {
                            Ok(receipt) => checkpoint_flushes.push_back((reply, receipt)),
                            Err(error) => {
                                let _ = reply.send(Err(error));
                            }
                        },
                        None => {}
                    }
                    while let Some(event) = writer.try_recv() {
                        let revision = event.revision();
                        let result = match event {
                            PersistenceEvent::Persisted { .. } => Ok(()),
                            PersistenceEvent::Failed { error, .. } => Err(error),
                        };
                        {
                            let mut local = local_output.lock().unwrap_or_else(|p| p.into_inner());
                            if local
                                .pending_revision
                                .is_some_and(|pending| pending <= revision)
                            {
                                local.error = result.clone().err();
                                if result.is_ok() {
                                    local.pending_revision = None;
                                }
                            }
                        }
                        for category in Category::ALL {
                            let slot = &mut pending[category.index()];
                            if let Some((scheduled, submission)) = *slot
                                && scheduled <= revision
                            {
                                // Failure retains the original coordinator payload for explicit
                                // Flush.
                                if result.is_ok() {
                                    *slot = None;
                                }
                                publish(Update::Saved {
                                    category,
                                    submission,
                                    revision,
                                    result: result.clone(),
                                });
                            }
                        }
                    }
                    local_pending = local_output.lock().unwrap_or_else(|p| p.into_inner()).pending_revision.is_some();
                    let mut index = 0;
                    while index < flushes.len() {
                        match flushes[index].2.try_poll() {
                            Some(result) => {
                                if let Some((category, submission, receipt)) = flushes.remove(index)
                                {
                                    // Success carries the flushed revision; a failure carries
                                    // the target it failed to reach, so a newer persist can
                                    // retire it.
                                    let revision = match &result {
                                        Ok(flushed) => *flushed,
                                        Err(_) => receipt.revision(),
                                    };
                                    publish(Update::Flushed {
                                        category,
                                        submission,
                                        revision: Some(revision),
                                        result: result.map(|_| ()),
                                    });
                                }
                            }
                            None => index += 1,
                        }
                    }
                    let mut index = 0;
                    while index < checkpoint_flushes.len() {
                        match checkpoint_flushes[index].1.try_poll() {
                            Some(result) => {
                                if let Some((reply, _)) = checkpoint_flushes.remove(index) {
                                    let _ = reply.send(result.map(|_| ()));
                                }
                            }
                            None => index += 1,
                        }
                    }
                }
                // Window Drop requests retirement without blocking UI cleanup.
                // The executable retains a completion handle through process exit.
                let deadline = closing_deadline
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .unwrap_or_else(|| Instant::now() + Duration::from_secs(2));
                let mut finalization = writer.begin_finalization(deadline);
                let mut finalization_wake = finalization.subscribe_wake();
                while !finalization.retirement_complete() {
                    if let Some(wake) = finalization_wake.as_mut() {
                        wake.borrow_and_update();
                    }
                    completion.result = match finalization.poll() {
                        Some(ClientPreferenceFinalizeOutcome::Persisted { .. }) => Ok(()),
                        Some(ClientPreferenceFinalizeOutcome::Failed { error }) => Err(error),
                        Some(ClientPreferenceFinalizeOutcome::TimedOut) => {
                            Err("Client preference shutdown timed out".into())
                        }
                        None => completion.result.clone(),
                    };
                    if !finalization.retirement_complete() {
                        let now = Instant::now();
                        match (finalization_wake.as_mut(), now < deadline) {
                            (Some(wake), true) => {
                                tokio::select! {
                                    _ = wake.changed() => {}
                                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {}
                                }
                            }
                            (Some(wake), false) => {
                                let _ = wake.changed().await;
                            }
                            (None, _) => {
                                tokio::time::sleep(Duration::from_millis(4)).await;
                            }
                        }
                    }
                }
            });
        Ok(Self {
            local,
            commands,
            latest,
            ui_wake,
            shutdown,
            activated,
        })
    }
    pub fn shutdown_handle(&self) -> PreferenceShutdown {
        self.shutdown.clone()
    }
    pub fn local_state(&self) -> LocalStateHandle {
        self.local.clone()
    }

    pub fn subscribe_updates(&self) -> Receiver<u64> {
        self.ui_wake.subscribe()
    }

    pub fn take(&self) -> Option<Update> {
        let update = self.latest.try_lock().ok()?.pop_front();
        if update.is_some() {
            self.shutdown.wake.notify_one();
        }
        update
    }

    pub fn take_next(&self) -> Option<Update> {
        let update = self
            .latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        if update.is_some() {
            self.shutdown.wake.notify_one();
        }
        update
    }
    /// Schedule the store's appearance/preset/locale tuple for one category. The
    /// payload is the current snapshot, so a later category cannot overwrite an
    /// earlier one's value with a stale document.
    pub fn save(
        &self,
        category: Category,
        submission: u64,
        value: &SettingsPreferences,
    ) -> Result<(), String> {
        debug_assert!(matches!(
            category,
            Category::Appearance | Category::Preset | Category::Locale
        ));
        self.commands
            .try_send(Command::Save {
                category,
                submission,
                preferences: ClientPreferences::new(
                    value.appearance,
                    value.theme_preset,
                    value.locale_override.clone(),
                )
                .with_theme_intensity(value.theme_intensity),
            })
            .map_err(|e| e.to_string())
    }

    /// One syntax appearance, on the same coalesced writer as every other patch.
    pub fn save_syntax_theme(
        &self,
        category: Category,
        submission: u64,
        patch: SyntaxThemePatch,
    ) -> Result<(), String> {
        debug_assert!(matches!(
            category,
            Category::SyntaxLight | Category::SyntaxDark
        ));
        self.commands
            .try_send(Command::SaveSyntaxTheme {
                category,
                submission,
                patch,
            })
            .map_err(|e| e.to_string())
    }
    pub fn save_materials(
        &self,
        submission: u64,
        materials: MaterialPreferences,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::SaveMaterials {
                submission,
                materials,
            })
            .map_err(|e| e.to_string())
    }
    pub fn save_notifications(
        &self,
        submission: u64,
        notifications: NotificationPreferences,
    ) -> Result<(), String> {
        self.commands
            .try_send(Command::SaveNotifications {
                submission,
                notifications,
            })
            .map_err(|e| e.to_string())
    }
    pub fn save_shortcuts(&self, submission: u64, patch: ShortcutPatch) -> Result<(), String> {
        self.commands
            .try_send(Command::SaveShortcuts { submission, patch })
            .map_err(|error| error.to_string())
    }

    pub fn save_fonts(&self, submission: u64, fonts: FontPreferences) -> Result<(), String> {
        self.commands
            .try_send(Command::SaveFonts { submission, fonts })
            .map_err(|e| e.to_string())
    }
    /// Retry one category's already-admitted revision through a tagged Flush.
    pub fn flush(&self, category: Category, submission: u64) -> Result<(), String> {
        self.commands
            .try_send(Command::Flush {
                category,
                submission,
            })
            .map_err(|e| e.to_string())
    }
}

impl Drop for Preferences {
    fn drop(&mut self) {
        self.shutdown.begin();
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, path::Path, thread};

    use morino_api::{BackendId, WorkspaceKey, snapshots::RegistrySnapshot};
    use morino_client_store::{
        ClientPreferenceCoordinator, ClientPreferenceStore, ClientPreferences,
    };
    use morino_domain::{
        settings::appearance::{AppearancePreference, ThemePreset},
        workspace::WorkspaceNaming,
    };

    use super::*;
    use crate::selection::Selection;

    fn store(path: &Path) -> ClientPreferenceStore {
        ClientPreferenceStore::remote(path, BackendId::parse("settings-fixture").unwrap(), || {
            Ok(RegistrySnapshot {
                version: None,
                archived_projects: Default::default(),
                host_name: None,
                projects: vec![],
                workspaces: vec![],
                workspace_naming: Default::default(),
            })
        })
        .unwrap()
    }
    fn next(worker: &Preferences) -> Update {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(update) = worker.take() {
                return update;
            }
            assert!(Instant::now() < deadline, "preference worker timed out");
            thread::sleep(Duration::from_millis(4));
        }
    }
    #[test]
    fn offline_settings_are_consumed_before_any_online_opener_and_keep_early_choices() {
        use std::sync::atomic::AtomicUsize;
        let opens = Arc::new(AtomicUsize::new(0));
        let opened = opens.clone();
        let local = SettingsPreferences {
            appearance: AppearancePreference::Dark,
            theme_preset: ThemePreset::Amber,
            locale_override: Some("zh-CN".into()),
            ..Default::default()
        };
        let expected = local.clone();
        let worker = Preferences::start_with_local(
            move || Ok(local),
            move || {
                opened.fetch_add(1, Ordering::SeqCst);
                Err::<ClientPreferenceStore, _>("daemon offline".into())
            },
        )
        .unwrap();
        let mut selection = Selection::default();
        selection.apply(next(&worker), Some(&worker));
        assert_eq!(selection.state.preferences(), &expected);
        assert!(selection.local_loaded);
        assert!(!selection.loaded, "offline hydration must not admit writes");
        assert!(worker.local_state().navigation().is_none());
        thread::sleep(Duration::from_millis(30));
        assert_eq!(opens.load(Ordering::SeqCst), 0);
        selection.select(AppearancePreference::System, Some(&worker));
        assert!(selection.feedback(Category::Appearance).unsaved);
        assert!(selection.feedback(Category::Appearance).error.is_none());
        worker.activate();
        selection.apply(next(&worker), Some(&worker));
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::System
        );
        assert_eq!(
            selection.state.preferences().theme_preset,
            ThemePreset::Amber
        );
        assert_eq!(selection.surface_error().as_deref(), Some("daemon offline"));
    }

    #[test]
    fn staged_online_hydration_persists_early_choice_without_replacing_local_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Dark,
                ThemePreset::Amber,
                Some("en-US".into()),
            ))
            .unwrap();
        let before = store.load_document().unwrap();
        let original = store.clone();
        let worker = Preferences::start_with_local(
            || {
                Ok(SettingsPreferences {
                    appearance: AppearancePreference::Dark,
                    theme_preset: ThemePreset::Amber,
                    locale_override: Some("en-US".into()),
                    ..Default::default()
                })
            },
            move || Ok(original),
        )
        .unwrap();
        let mut selection = Selection::default();
        // A choice made before the local read completes must survive both phases.
        selection.select(AppearancePreference::System, Some(&worker));
        selection.apply(next(&worker), Some(&worker));
        assert!(selection.local_loaded && !selection.loaded);
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::System
        );
        assert_eq!(store.load_document().unwrap(), before);
        worker.activate();
        selection.apply(next(&worker), Some(&worker));
        assert!(selection.loaded && selection.feedback(Category::Appearance).unsaved);
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::System
        );
        selection.apply(next(&worker), Some(&worker));
        assert!(!selection.feedback(Category::Appearance).unsaved);
        let mut expected = before;
        expected.appearance = AppearancePreference::System;
        assert_eq!(store.load_document().unwrap(), expected);
        worker.shutdown_handle().wait().unwrap();
    }

    #[test]
    fn closing_before_local_activation_never_opens_the_daemon() {
        let worker = Preferences::start_with_local(
            || Ok(SettingsPreferences::default()),
            || -> Result<ClientPreferenceStore, String> {
                panic!("an unactivated preference worker must not connect")
            },
        )
        .unwrap();
        assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
        worker.shutdown_handle().wait().unwrap();
    }

    #[test]
    fn local_hydration_does_not_consume_settings_update() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        let expected = store.load_document().unwrap();
        let worker = Preferences::start(move || Ok(store)).unwrap();
        let local = worker.local_state();
        assert!(matches!(next(&worker), Update::Loaded(_)));
        assert_eq!(
            local.navigation(),
            Some(LocalNavigation {
                active_workspace: expected.active_workspace,
                available_backends: expected
                    .backends
                    .into_iter()
                    .map(|entry| entry.backend_id)
                    .collect(),
            })
        );
        assert!(local.error().is_none());
    }

    #[test]
    fn local_bootstrap_error_is_visible_without_stealing_settings_error() {
        let worker =
            Preferences::start(|| Err::<ClientPreferenceStore, _>("identity refused".into()))
                .unwrap();
        let local = worker.local_state();
        assert!(matches!(next(&worker), Update::Error(_)));
        assert_eq!(local.error().as_deref(), Some("identity refused"));
        assert!(local.navigation().is_none());
    }

    #[test]
    fn late_hydration_preserves_explicit_system_and_unrelated_fields_then_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Dark,
                ThemePreset::Amber,
                Some("en-US".into()),
            ))
            .unwrap();
        let before = store.load_document().unwrap();
        let original = store.clone();
        let worker = Preferences::start(move || Ok(original)).unwrap();
        let mut selection = Selection::default();
        selection.select(AppearancePreference::System, Some(&worker));
        assert!(selection.feedback(Category::Appearance).error.is_none());
        selection.apply(next(&worker), Some(&worker));
        assert!(selection.loaded && selection.feedback(Category::Appearance).unsaved);
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::System
        );
        assert_eq!(
            selection.state.preferences().theme_preset,
            ThemePreset::Amber
        );
        assert_eq!(
            selection.state.preferences().locale_override.as_deref(),
            Some("en-US")
        );
        selection.apply(next(&worker), Some(&worker));
        assert!(!selection.feedback(Category::Appearance).unsaved);
        let mut expected = before;
        expected.appearance = AppearancePreference::System;
        assert_eq!(store.load_document().unwrap(), expected);
        drop(worker);
    }
    #[test]
    fn failed_write_is_visible_and_stale_success_does_not_clear_unsaved_choice() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        let worker = Preferences::start(move || Ok(store)).unwrap();
        let mut selection = Selection::default();
        selection.apply(next(&worker), Some(&worker));
        std::fs::write(dir.path().join("client-state-v4.json"), b"corrupt input").unwrap();
        selection.select(AppearancePreference::Light, Some(&worker));
        selection.apply(next(&worker), Some(&worker));
        assert!(selection.feedback(Category::Appearance).unsaved);
        assert!(selection.feedback(Category::Appearance).error.is_some());
        selection.apply(
            Update::Saved {
                category: Category::Appearance,
                revision: 0,
                submission: 0,
                result: Ok(()),
            },
            Some(&worker),
        );
        assert!(
            selection.feedback(Category::Appearance).unsaved
                && selection.feedback(Category::Appearance).error.is_some()
        );
        assert_eq!(
            std::fs::read(dir.path().join("client-state-v4.json")).unwrap(),
            b"corrupt input"
        );
    }
    #[test]
    fn refused_hydration_never_schedules_defaults_and_closing_refuses_selection() {
        let worker = Preferences::start(|| {
            Err::<ClientPreferenceStore, _>("backend identity refused".into())
        })
        .unwrap();
        let mut selection = Selection::default();
        selection.select(AppearancePreference::Dark, Some(&worker));
        selection.apply(next(&worker), Some(&worker));
        assert!(!selection.loaded);
        assert_eq!(
            selection.surface_error().as_deref(),
            Some("backend identity refused")
        );
        selection.state.set_closing(true);
        selection.select(AppearancePreference::Light, Some(&worker));
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::Dark
        );
    }
    #[test]
    fn finalization_uses_original_expired_deadline_without_renewal() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer =
            ClientPreferenceCoordinator::new(store(&dir.path().join("client-state-v4.json")));
        writer
            .schedule(ClientPreferences::new(
                AppearancePreference::Light,
                ThemePreset::Amber,
                None,
            ))
            .unwrap();
        let deadline = Instant::now() - Duration::from_millis(1);
        let mut finalization = writer.begin_finalization(deadline);
        assert_eq!(
            finalization.poll(),
            Some(morino_client_store::ClientPreferenceFinalizeOutcome::TimedOut)
        );
        while !finalization.retirement_complete() {
            finalization.poll();
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            finalization.poll(),
            Some(morino_client_store::ClientPreferenceFinalizeOutcome::TimedOut)
        );
    }

    #[test]
    fn appearance_worker_preserves_nondefault_fonts_syntax_file_overrides_navigation_and_snapshot()
    {
        use morino_client_store::{
            dock::{NavigatorMode, WorkspaceSnapshot},
            state::ClientStateV4,
        };
        use morino_domain::{
            settings::{
                fonts::FontPreferences,
                syntax::{FileLanguageOverrides, SyntaxThemePreferences},
            },
            workspace::{
                ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceFileId, WorkspaceId,
            },
        };
        let dir = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("settings-fixture").unwrap();
        let project = ProjectMetadata {
            id: ProjectId::from_persisted_path(&dir.path().join("daemon-only")).unwrap(),
            display_name: "Sentinel project".into(),
            description: Some("preserve description".into()),
        };
        let workspace = WorkspaceDefinition {
            id: WorkspaceId::new(),
            project_id: project.id.clone(),
            checkout: None,
            name: "Sentinel workspace".into(),
            session_ids: vec![],
        };
        let rows = RegistrySnapshot {
            version: None,
            archived_projects: Default::default(),
            host_name: None,
            projects: vec![project.clone()],
            workspaces: vec![workspace.clone()],
            workspace_naming: HashMap::from([(workspace.id.clone(), WorkspaceNaming::user())]),
        };
        let mut seed = ClientStateV4::new("remote-client-v1".into(), backend.clone());
        seed.appearance = AppearancePreference::Dark;
        seed.theme_preset = ThemePreset::Amber;
        seed.locale_override = Some("en-US".into());
        seed.fonts = FontPreferences {
            unified: Some("Fixture Unified".into()),
            ui: Some("Fixture UI".into()),
            terminal: Some("Fixture Mono".into()),
            file: Some("Fixture File".into()),
            ..Default::default()
        };
        seed.syntax_themes = SyntaxThemePreferences {
            light: Some("fixture-light".into()),
            dark: Some("fixture-dark".into()),
        };
        seed.active_workspace = Some(WorkspaceKey {
            backend: backend.clone(),
            workspace: workspace.id.clone(),
        });
        seed.backends[0].project_order = vec![project.id.clone()];
        seed.backends[0].workspace_order = vec![workspace.id.clone()];
        let mut snapshot =
            WorkspaceSnapshot::for_workspace(workspace.id.clone(), project.id.as_path());
        snapshot.navigator_mode = NavigatorMode::Files;
        snapshot.navigator_width = 317.0;
        snapshot.navigator_visible = false;
        snapshot.files_panel_visible = true;
        snapshot.files_panel_width = 291.0;
        snapshot.expanded_paths = vec![WorkspaceFileId::new("src").unwrap()];
        seed.backends[0]
            .snapshots
            .insert(workspace.id.clone(), snapshot);
        let mut languages = FileLanguageOverrides::default();
        languages
            .set(
                WorkspaceFileId::new("src/sentinel.rs").unwrap(),
                Some("fixture-rust".into()),
            )
            .unwrap();
        seed.backends[0]
            .file_languages
            .insert(workspace.id.clone(), languages);
        let path = dir.path().join("client-state-v4.json");
        morino_client_store::write_client_state_atomic(&path, &seed).unwrap();
        let store = ClientPreferenceStore::remote(path, backend, move || Ok(rows.clone())).unwrap();
        let mut expected = store.load_document().unwrap();
        let original = store.clone();
        let worker = Preferences::start(move || Ok(original)).unwrap();
        let mut selection = Selection::default();
        selection.select(AppearancePreference::Light, Some(&worker));
        selection.select(AppearancePreference::Dark, Some(&worker));
        selection.select(AppearancePreference::System, Some(&worker));
        selection.apply(next(&worker), Some(&worker));
        assert_eq!(selection.state.preferences().fonts, expected.fonts);
        assert_eq!(selection.state.preferences().syntax, expected.syntax_themes);
        assert!(
            selection.feedback(Category::Appearance).unsaved,
            "queue admission is not durability"
        );
        selection.apply(next(&worker), Some(&worker));
        assert!(!selection.feedback(Category::Appearance).unsaved);
        expected.appearance = AppearancePreference::System;
        assert_eq!(store.load_document().unwrap(), expected);
    }

    #[test]
    fn full_command_queue_keeps_latest_explicit_intent_and_rejects_stale_success() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        let document = store.load_document().unwrap();
        let (release, wait) = std::sync::mpsc::sync_channel(1);
        let worker = Preferences::start(move || {
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(store)
        })
        .unwrap();
        // Pause only the injected open operation. The actual bounded production
        // command queue is filled, not a second admission algorithm.
        for submission in 1..=8 {
            worker
                .save(
                    Category::Appearance,
                    submission,
                    &SettingsPreferences::default(),
                )
                .unwrap();
        }
        let mut selection = Selection::default();
        selection.apply(
            Update::Loaded(SettingsPreferences {
                appearance: document.appearance,
                theme_preset: document.theme_preset,
                theme_intensity: document.theme_intensity,
                locale_override: document.locale_override,
                fonts: document.fonts,
                shortcuts: document.shortcuts,
                materials: document.materials,
                notifications: document.notifications,
                syntax: document.syntax_themes,
            }),
            None,
        );
        selection.select(AppearancePreference::Dark, Some(&worker));
        assert!(
            selection.feedback(Category::Appearance).unsaved
                && selection.feedback(Category::Appearance).error.is_some()
        );
        selection.select(AppearancePreference::System, Some(&worker));
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::System
        );
        selection.apply(
            Update::Saved {
                category: Category::Appearance,
                revision: 0,
                submission: 1,
                result: Ok(()),
            },
            Some(&worker),
        );
        assert!(
            selection.feedback(Category::Appearance).unsaved
                && selection.feedback(Category::Appearance).error.is_some()
        );
        release.send(()).unwrap();
    }

    #[test]
    fn actual_worker_drop_captures_one_deadline_before_blocked_bootstrap_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        let (release, wait) = std::sync::mpsc::sync_channel(1);
        let worker = Preferences::start(move || {
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(store)
        })
        .unwrap();
        let deadline = worker.shutdown.deadline.clone();
        let stop = worker.shutdown.stop.clone();
        let before = Instant::now();
        drop(worker);
        let captured = deadline.lock().unwrap().unwrap();
        assert!(stop.load(Ordering::Acquire));
        assert!(captured >= before + Duration::from_secs(2));
        release.send(()).unwrap();
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            *deadline.lock().unwrap(),
            Some(captured),
            "bootstrap/retirement must not renew Drop's absolute deadline"
        );
    }

    #[test]
    fn shutdown_wait_preserves_admitted_patch_before_coalescing_and_reports_bootstrap_failure() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir.path().join("client-state-v4.json"));
        let original = store.clone();
        let worker = Preferences::start(move || Ok(original)).unwrap();
        assert!(matches!(next(&worker), Update::Loaded(_)));
        let preferences = SettingsPreferences {
            appearance: AppearancePreference::Light,
            ..SettingsPreferences::default()
        };
        worker.save(Category::Appearance, 1, &preferences).unwrap();
        let shutdown = worker.shutdown_handle();
        drop(worker); // No 300 ms debounce or sleep before executable exit.
        shutdown.wait().unwrap();
        assert_eq!(
            store.load_document().unwrap().appearance,
            AppearancePreference::Light
        );
        let deadline = *shutdown.deadline.lock().unwrap();
        shutdown.wait().unwrap();
        assert_eq!(*shutdown.deadline.lock().unwrap(), deadline);

        let worker = Preferences::start(|| {
            Err::<ClientPreferenceStore, _>("bootstrap identity refused".into())
        })
        .unwrap();
        let shutdown = worker.shutdown_handle();
        drop(worker);
        assert_eq!(shutdown.wait(), Err("bootstrap identity refused".into()));
    }

    #[test]
    fn failed_write_explicit_flush_persists_same_submission_and_clears_save_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let store = store(&path);
        let original_bytes = std::fs::read(&path).unwrap();
        let mut expected = store.load_document().unwrap();
        let original = store.clone();
        let worker = Preferences::start(move || Ok(original)).unwrap();
        let mut selection = Selection::default();
        selection.apply(next(&worker), Some(&worker));
        std::fs::write(&path, b"corrupt owned fixture").unwrap();
        selection.select(AppearancePreference::Light, Some(&worker));
        let failure = next(&worker);
        let (submission, revision) = match &failure {
            Update::Saved {
                category: Category::Appearance,
                submission,
                revision,
                result: Err(_),
            } => (*submission, *revision),
            _ => panic!("expected original appearance failure receipt"),
        };
        assert!(
            matches!(&failure, Update::Saved { submission: failed, result: Err(_), .. } if *failed == submission)
        );
        selection.apply(failure, Some(&worker));
        assert!(
            selection.feedback(Category::Appearance).unsaved
                && selection.feedback(Category::Appearance).error.is_some()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt owned fixture");
        std::fs::write(&path, original_bytes).unwrap();
        // No new Save/schedule: the original coordinator retries its retained
        // payload/revision only because the user explicitly requests Flush.
        worker.flush(Category::Appearance, submission).unwrap();
        let persisted = next(&worker);
        assert!(
            matches!(&persisted, Update::Saved { category: Category::Appearance, submission: saved, revision: saved_revision, result: Ok(()) } if *saved == submission && *saved_revision == revision)
        );
        selection.apply(persisted, Some(&worker));
        assert!(!selection.feedback(Category::Appearance).unsaved);
        assert!(selection.feedback(Category::Appearance).error.is_none());
        expected.appearance = AppearancePreference::Light;
        assert_eq!(store.load_document().unwrap(), expected);
    }

    #[test]
    fn old_failed_submission_flush_success_cannot_clear_new_unadmitted_choice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let store = store(&path);
        let original_bytes = std::fs::read(&path).unwrap();
        let original = store.clone();
        let worker = Preferences::start(move || Ok(original)).unwrap();
        let mut selection = Selection::default();
        selection.apply(next(&worker), Some(&worker));
        std::fs::write(&path, b"corrupt owned fixture").unwrap();
        selection.select(AppearancePreference::Light, Some(&worker));
        let failure = next(&worker);
        let failed_submission = match &failure {
            Update::Saved {
                category: Category::Appearance,
                submission,
                result: Err(_),
                ..
            } => *submission,
            _ => panic!("expected original appearance failure receipt"),
        };
        selection.apply(failure, Some(&worker));
        assert!(
            selection.feedback(Category::Appearance).unsaved
                && selection.feedback(Category::Appearance).error.is_some()
        );
        // A newer explicit choice advances the UI intent even when admission is
        // unavailable. The old original writer still owns only the Light payload.
        selection.select(AppearancePreference::Dark, None);
        let admission_error = selection.feedback(Category::Appearance).error.clone();
        assert!(admission_error.is_some());
        assert!(selection.feedback(Category::Appearance).unsaved);
        std::fs::write(&path, original_bytes).unwrap();
        worker
            .flush(Category::Appearance, failed_submission)
            .unwrap();
        let persisted = next(&worker);
        assert!(
            matches!(&persisted, Update::Saved { submission, result: Ok(()), .. } if *submission == failed_submission)
        );
        selection.apply(persisted, Some(&worker));
        assert_eq!(
            store.load_document().unwrap().appearance,
            AppearancePreference::Light
        );
        assert_eq!(
            selection.state.preferences().appearance,
            AppearancePreference::Dark
        );
        assert!(selection.feedback(Category::Appearance).unsaved);
        assert_eq!(
            selection.feedback(Category::Appearance).error,
            admission_error
        );
    }

    #[test]
    fn shutdown_completion_survives_expiry_and_missing_receipt_does_not_renew_deadline() {
        let deadline = Instant::now() - Duration::from_millis(1);
        let shutdown = PreferenceShutdown {
            stop: Arc::new(AtomicBool::new(false)),
            opened: Arc::new(AtomicBool::new(false)),
            deadline: Arc::new(Mutex::new(Some(deadline))),
            wake: Arc::new(Notify::new()),
            completion: Arc::new((Mutex::new(Some(Ok(()))), Condvar::new())),
        };
        assert_eq!(shutdown.wait(), Ok(()));
        *shutdown.completion.0.lock().unwrap() = Some(Err("original write failed".into()));
        assert_eq!(shutdown.wait(), Err("original write failed".into()));
        *shutdown.completion.0.lock().unwrap() = None;
        assert_eq!(
            shutdown.wait(),
            Err("Client preference shutdown timed out".into())
        );
        assert_eq!(*shutdown.deadline.lock().unwrap(), Some(deadline));
    }

    mod categories {
        use morino_client_store::ClientPreferences;
        use morino_domain::settings::{
            fonts::FontTarget, locale::LocalePreference, syntax::SyntaxThemePatch,
        };

        use super::*;

        #[test]
        fn material_choices_use_category_receipts_and_reload_the_saved_toggle_and_intensity() {
            use morino_domain::settings::material::{MaterialIntensity, MaterialPreferences};
            let dir = tempfile::tempdir().unwrap();
            let store = store(&dir.path().join("preferences.json"));
            store
                .apply_materials(MaterialPreferences {
                    enabled: true,
                    intensity: MaterialIntensity::new(88).unwrap(),
                })
                .unwrap();
            let original = store.clone();
            let worker = Preferences::start(move || Ok(original)).unwrap();
            let mut selection = Selection::default();
            selection.select_material_enabled(false, Some(&worker));
            selection.apply(next(&worker), Some(&worker));
            assert_eq!(
                selection.state.preferences().materials,
                MaterialPreferences {
                    enabled: false,
                    intensity: MaterialIntensity::new(88).unwrap()
                }
            );
            selection.apply(next(&worker), Some(&worker));
            assert!(!selection.feedback(Category::Materials).unsaved);
            selection.select_material_intensity(MaterialIntensity::new(52).unwrap(), None);
            assert!(selection.feedback(Category::Materials).unsaved);
            assert!(selection.feedback(Category::Materials).error.is_some());
            selection.select(AppearancePreference::Dark, Some(&worker));
            selection.apply(next(&worker), Some(&worker));
            assert!(
                selection.feedback(Category::Materials).unsaved,
                "appearance cannot acknowledge materials"
            );
            selection.retry(Category::Materials, Some(&worker));
            selection.apply(next(&worker), Some(&worker));
            assert!(!selection.feedback(Category::Materials).unsaved);
            let expected = MaterialPreferences {
                enabled: false,
                intensity: MaterialIntensity::new(52).unwrap(),
            };
            assert_eq!(store.load_materials().unwrap(), expected);
            let shutdown = worker.shutdown_handle();
            drop(worker);
            shutdown.wait().unwrap();
            let worker = Preferences::start(move || Ok(store)).unwrap();
            let mut selection = Selection::default();
            selection.apply(next(&worker), Some(&worker));
            assert_eq!(selection.state.preferences().materials, expected);
            assert_eq!(
                selection.state.preferences().appearance,
                AppearancePreference::Dark
            );
            selection.reset_materials(Some(&worker));
            selection.apply(next(&worker), Some(&worker));
            assert_eq!(
                selection.state.preferences().materials,
                MaterialPreferences::default()
            );
            assert!(!selection.feedback(Category::Materials).unsaved);
        }

        #[test]
        fn early_explicit_none_font_reset_and_locale_wait_for_validated_load() {
            let dir = tempfile::tempdir().unwrap();
            let store = store(&dir.path().join("preferences.json"));
            let mut preferences = SettingsPreferences::default();
            preferences.fonts.ui = Some("Persisted UI".into());
            preferences.syntax.light = Some("persisted-light".into());
            store
                .apply(&ClientPreferences::new(
                    AppearancePreference::Dark,
                    ThemePreset::Amber,
                    Some("en-US".into()),
                ))
                .unwrap();
            // Seed remaining categories through their original independent store writes.
            store.apply_fonts(preferences.fonts).unwrap();
            store
                .apply_syntax_theme_patch(SyntaxThemePatch::Light(preferences.syntax.light))
                .unwrap();
            let original = store.clone();
            let worker = Preferences::start(move || Ok(original)).unwrap();
            let mut selection = Selection::default();
            selection.select_font(FontTarget::Ui, None, Some(&worker));
            selection.select_syntax_theme(false, None, Some(&worker));
            selection.select_locale(LocalePreference::System, Some(&worker));
            assert!(!selection.loaded);
            selection.apply(next(&worker), Some(&worker));
            assert!(selection.loaded);
            for _ in 0..3 {
                selection.apply(next(&worker), Some(&worker));
            }
            assert_eq!(selection.state.preferences().fonts.ui, None);
            assert_eq!(selection.state.preferences().syntax.light, None);
            assert_eq!(selection.state.preferences().locale_override, None);
            assert_eq!(
                selection.state.preferences().theme_preset,
                ThemePreset::Amber
            );
            let document = store.load_document().unwrap();
            assert_eq!(document.fonts.ui, None);
            assert_eq!(document.syntax_themes.light, None);
            assert_eq!(document.locale_override, None);
        }

        #[test]
        fn category_success_cannot_clear_other_dirty_category_or_report_false_stored() {
            let dir = tempfile::tempdir().unwrap();
            let store = store(&dir.path().join("preferences.json"));
            let worker = Preferences::start(move || Ok(store)).unwrap();
            let mut selection = Selection::default();
            selection.apply(next(&worker), Some(&worker));
            selection.select(AppearancePreference::Dark, Some(&worker));
            selection.select_preset(ThemePreset::Amber, None);
            assert!(selection.feedback(Category::Appearance).unsaved);
            assert!(selection.feedback(Category::Preset).unsaved);
            selection.apply(next(&worker), Some(&worker));
            assert!(!selection.feedback(Category::Appearance).unsaved);
            assert!(selection.feedback(Category::Preset).unsaved);
            assert!(selection.feedback(Category::Preset).error.is_some());
            selection.retry(Category::Preset, Some(&worker));
            assert!(
                selection.feedback(Category::Preset).unsaved,
                "admission is not Stored"
            );
            selection.apply(next(&worker), Some(&worker));
            assert!(!selection.feedback(Category::Preset).unsaved);
            assert!(selection.feedback(Category::Preset).error.is_none());
        }
    }

    mod file_tree {
        use std::sync::atomic::AtomicUsize;

        use morino_client_store::ClientPreferenceStore;
        use morino_domain::settings::file_tree::{
            FileTreePreferences, FileTreeSortDirection, FileTreeSortField,
        };
        use tokio::runtime::Builder;

        use super::*;

        fn choice() -> FileTreePreferences {
            FileTreePreferences {
                field: FileTreeSortField::Type,
                direction: FileTreeSortDirection::Descending,
                show_hidden: false,
            }
        }

        #[test]
        fn file_tree_choices_wait_for_hydration_and_share_the_existing_preference_writer() {
            let dir = tempfile::tempdir().unwrap();
            let store = store(&dir.path().join("client-state-v4.json"));
            store.apply_file_tree(choice()).unwrap();
            let original = store.clone();
            let (entered, blocked) = std::sync::mpsc::channel();
            let (release, gate) = std::sync::mpsc::channel();
            let worker = Preferences::start(move || {
                entered.send(()).unwrap();
                gate.recv().unwrap();
                Ok(original)
            })
            .unwrap();
            let local = worker.local_state();
            blocked.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(local.file_tree(), None);
            assert!(
                local
                    .save_file_tree(FileTreePreferences::default())
                    .is_err()
            );
            assert_eq!(store.load_file_tree().unwrap(), choice());
            release.send(()).unwrap();
            let mut selection = Selection::default();
            selection.apply(next(&worker), Some(&worker));
            assert_eq!(local.file_tree(), Some(choice()));
            let expected = FileTreePreferences {
                field: FileTreeSortField::Modified,
                ..choice()
            };
            local.save_file_tree(expected).unwrap();
            assert_eq!(
                local.file_tree(),
                Some(expected),
                "admitted choice need not await writer"
            );
            selection.select(AppearancePreference::Light, Some(&worker));
            selection.apply(next(&worker), Some(&worker));
            let document = store.load_document().unwrap();
            assert_eq!(document.file_tree, expected);
            assert_eq!(document.appearance, AppearancePreference::Light);
            assert!(local.error().is_none());
            drop(worker);
            let reopened = Preferences::start(move || Ok(store)).unwrap();
            assert!(matches!(next(&reopened), Update::Loaded(_)));
            assert_eq!(reopened.local_state().file_tree(), Some(expected));
        }

        #[test]
        fn backend_identity_failure_reaches_nonconsuming_file_tree_hydration() {
            let dir = tempfile::tempdir().unwrap();
            let available = Arc::new(AtomicBool::new(true));
            let current = available.clone();
            let store = ClientPreferenceStore::remote(
                dir.path().join("client-state-v4.json"),
                BackendId::parse("settings-fixture").unwrap(),
                move || {
                    if current.load(Ordering::Acquire) {
                        Ok(RegistrySnapshot::default())
                    } else {
                        Err("captured backend unavailable".into())
                    }
                },
            )
            .unwrap();
            available.store(false, Ordering::Release);
            let worker = Preferences::start(move || Ok(store)).unwrap();
            let local = worker.local_state();
            assert!(matches!(next(&worker), Update::Error(_)));
            assert!(
                local
                    .error()
                    .unwrap()
                    .contains("captured backend unavailable")
            );
            assert!(local.file_tree().is_none());
            assert!(local.navigation().is_none());
            assert!(local.save_file_tree(choice()).is_err());
        }

        #[test]
        fn full_or_disconnected_file_tree_queue_never_changes_the_effective_choice() {
            let (commands, mut receiver) = mpsc::channel(8);
            let local = LocalStateHandle {
                commands,
                state: Arc::new(Mutex::new(LocalState::default())),
                opened: Arc::new(AtomicBool::new(true)),
                retry: None,
            };
            assert!(local.save_file_tree(choice()).is_err());
            assert!(receiver.try_recv().is_err());
            local.state.lock().unwrap().file_tree = Some(FileTreePreferences::default());
            for _ in 0..8 {
                local.save_file_tree(choice()).unwrap();
            }
            assert!(
                local
                    .save_file_tree(FileTreePreferences::default())
                    .is_err()
            );
            assert_eq!(local.file_tree(), Some(choice()));
            for _ in 0..8 {
                assert!(
                    matches!(receiver.try_recv().unwrap(), Command::SaveFileTree(value) if value == choice())
                );
            }
            drop(receiver);
            assert!(
                local
                    .save_file_tree(FileTreePreferences::default())
                    .is_err()
            );
            assert_eq!(local.file_tree(), Some(choice()));
        }

        #[test]
        fn refused_file_tree_write_retains_choice_and_original_bytes_and_reports_error() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("client-state-v4.json");
            let store = store(&path);
            let worker = Preferences::start(move || Ok(store)).unwrap();
            assert!(matches!(next(&worker), Update::Loaded(_)));
            let local = worker.local_state();
            std::fs::write(&path, b"corrupt input").unwrap();
            local.save_file_tree(choice()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while local.error().is_none() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(4));
            }
            assert_eq!(local.file_tree(), Some(choice()));
            assert_eq!(std::fs::read(&path).unwrap(), b"corrupt input");
            assert!(
                worker.take().is_none(),
                "Files failure is not a settings-category success or failure"
            );
        }

        #[test]
        fn retryable_opener_recovers_file_tree_and_clears_surface_error_on_retry() {
            let dir = tempfile::tempdir().unwrap();
            let store = store(&dir.path().join("client-state-v4.json"));
            store.apply_file_tree(choice()).unwrap();
            let attempts = Arc::new(AtomicUsize::new(0));
            let attempt_count = attempts.clone();
            let runtime = Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let worker = Preferences::start_with_local_retry_on(
        runtime.handle(),
        || Ok(SettingsPreferences::default()),
        move || {
            if attempt_count.fetch_add(1, Ordering::AcqRel) == 0 {
                Err("daemon management connect: external daemon is unavailable; this profile has no start authority".into())
            } else {
                Ok(store.clone())
            }
        },
    )
    .unwrap();
            let local = worker.local_state();
            let mut selection = Selection::default();
            selection.apply(next(&worker), Some(&worker));
            assert!(selection.local_loaded);
            worker.activate();
            selection.apply(next(&worker), Some(&worker));
            assert!(!selection.loaded);
            assert!(selection.surface_error().is_some());
            assert!(local.file_tree().is_none());
            assert!(local.error().is_some());

            local.retry_open();
            selection.apply(next(&worker), Some(&worker));
            assert!(selection.loaded);
            assert!(selection.surface_error().is_none());
            assert_eq!(local.file_tree(), Some(choice()));
            assert!(local.navigation().is_some());
            assert!(local.error().is_none());

            // Subsequent retries after hydration are no-ops.
            local.retry_open();
            assert_eq!(attempts.load(Ordering::Acquire), 2);
            let shutdown = worker.shutdown_handle();
            drop(worker);
            shutdown.wait().unwrap();
        }

        #[test]
        fn retryable_opener_shutdown_preserves_bootstrap_error_without_blocking() {
            let runtime = Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let worker = Preferences::start_with_local_retry_on(
                runtime.handle(),
                || Ok(SettingsPreferences::default()),
                || Err::<ClientPreferenceStore, _>("bootstrap unavailable".into()),
            )
            .unwrap();
            assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
            worker.activate();
            assert!(matches!(next(&worker), Update::Error(_)));
            let shutdown = worker.shutdown_handle();
            drop(worker);
            assert_eq!(shutdown.wait(), Err("bootstrap unavailable".into()));
        }

        #[test]
        fn wait_for_install_allows_bootstrap_failure_while_preserving_wait_error() {
            let runtime = Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let worker = Preferences::start_with_local_retry_on(
                runtime.handle(),
                || Ok(SettingsPreferences::default()),
                || Err::<ClientPreferenceStore, _>("bootstrap unavailable".into()),
            )
            .unwrap();
            assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
            worker.activate();
            assert!(matches!(next(&worker), Update::Error(_)));
            let shutdown = worker.shutdown_handle();
            assert_eq!(shutdown.wait(), Err("bootstrap unavailable".into()));
            assert_eq!(shutdown.wait_for_install(), Ok(()));
            assert_eq!(shutdown.wait_for_install(), Ok(()));
        }

        #[test]
        fn wait_for_install_propagates_write_errors_after_open_and_is_repeatable_on_success() {
            let deadline = Instant::now() + Duration::from_secs(1);
            let shutdown = PreferenceShutdown {
                stop: Arc::new(AtomicBool::new(false)),
                opened: Arc::new(AtomicBool::new(true)),
                deadline: Arc::new(Mutex::new(Some(deadline))),
                wake: Arc::new(Notify::new()),
                completion: Arc::new((
                    Mutex::new(Some(Err("write failed".into()))),
                    Condvar::new(),
                )),
            };
            assert_eq!(shutdown.wait_for_install(), Err("write failed".into()));
            *shutdown.completion.0.lock().unwrap() = Some(Ok(()));
            assert_eq!(shutdown.wait_for_install(), Ok(()));
            assert_eq!(shutdown.wait_for_install(), Ok(()));
        }

        #[test]
        fn flush_blocking_persists_debounced_locale_and_keeps_worker_alive() {
            use morino_domain::settings::locale::{LocalePreference, SupportedLocale};

            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("client-state-v4.json");
            let runtime = Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let open_path = path.clone();
            let worker = Preferences::start_with_local_retry_on(
                runtime.handle(),
                || Ok(SettingsPreferences::default()),
                move || ClientPreferenceStore::device_local(&open_path).map_err(|e| e.to_string()),
            )
            .unwrap();
            assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
            worker.activate();
            let mut selection = Selection::default();
            selection.apply(next(&worker), Some(&worker));
            assert!(selection.loaded);

            let local = worker.local_state();
            selection.select_locale(
                LocalePreference::Explicit(SupportedLocale::ZhCn),
                Some(&worker),
            );
            local.flush_blocking(Duration::from_secs(2)).unwrap();
            let saved = ClientPreferenceStore::read_local_document(&path)
                .unwrap()
                .unwrap();
            assert_eq!(saved.locale_override.as_deref(), Some("zh-CN"));

            selection.select_locale(
                LocalePreference::Explicit(SupportedLocale::EnUs),
                Some(&worker),
            );
            local.flush_blocking(Duration::from_secs(2)).unwrap();
            let saved = ClientPreferenceStore::read_local_document(&path)
                .unwrap()
                .unwrap();
            assert_eq!(saved.locale_override.as_deref(), Some("en-US"));
        }
    }
}
