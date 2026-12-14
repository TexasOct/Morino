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
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::{
    runtime::{Handle, Runtime},
    sync::{Notify, mpsc},
};

use octarium_client_store::{
    ClientFlushReceipt, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
    ClientPreferenceStore, ClientPreferences, PersistenceEvent,
};
use octarium_domain::settings::{
    fonts::FontPreferences, material::MaterialPreferences, shortcuts::ShortcutPatch,
    syntax::SyntaxThemePatch,
};

use crate::SettingsPreferences;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalNavigation {
    pub active_workspace: Option<octarium_api::WorkspaceKey>,
    pub available_backends: Vec<octarium_api::BackendId>,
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
    SyntaxLight,
    SyntaxDark,
    Shortcuts,
}

impl Category {
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Preset,
        Self::Locale,
        Self::Fonts,
        Self::Materials,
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
    SaveFileTree(octarium_domain::settings::file_tree::FileTreePreferences),
    SaveActiveWorkspace(octarium_api::WorkspaceKey),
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
    retry: Option<Arc<RetryOpen>>,
}

#[derive(Default)]
struct LocalState {
    navigation: Option<LocalNavigation>,
    pending_revision: Option<u64>,
    file_tree: Option<octarium_domain::settings::file_tree::FileTreePreferences>,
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
    pub fn file_tree(&self) -> Option<octarium_domain::settings::file_tree::FileTreePreferences> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .file_tree
    }

    pub fn save_file_tree(
        &self,
        preferences: octarium_domain::settings::file_tree::FileTreePreferences,
    ) -> Result<(), String> {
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
    pub fn save_active_workspace(&self, key: octarium_api::WorkspaceKey) -> Result<(), String> {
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
    static RUNTIME: std::sync::OnceLock<Result<Runtime, String>> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .thread_name("octarium-settings-tasks")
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
        let shutdown = PreferenceShutdown {
            stop,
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
                    locale_override: document.locale_override,
                    fonts: document.fonts,
                    shortcuts: document.shortcuts,
                    materials: document.materials,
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
                        _ = writer_wake.changed(), if pending.iter().any(Option::is_some) || !flushes.is_empty() || local_pending => None,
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

    pub fn subscribe_updates(&self) -> tokio::sync::watch::Receiver<u64> {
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
                ),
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
mod tests;
