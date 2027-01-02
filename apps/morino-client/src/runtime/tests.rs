//! In-crate fixtures for client workspace and daemon management tests.
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64},
        mpsc,
    },
};

use morino_domain::settings::locale::SupportedLocale;
use morino_ui_core::runtime::{
    activity::{ClientActivityMode, PlatformSyncPolicy},
    clock::SleepGapDetector,
    worker::RuntimeEnv,
};

use super::*;
use crate::management::LocalProfile;

mod rename;

pub(in crate::runtime) struct FakeClock {
    state: Mutex<(Instant, morino_ui_core::runtime::clock::ClockSample)>,
}

impl FakeClock {
    pub(in crate::runtime) fn new(awake_secs: u64, continuous_secs: u64) -> Self {
        Self {
            state: Mutex::new((
                Instant::now(),
                morino_ui_core::runtime::clock::ClockSample {
                    awake: Duration::from_secs(awake_secs),
                    continuous: Duration::from_secs(continuous_secs),
                },
            )),
        }
    }

    pub(in crate::runtime) fn advance(&self, awake: Duration, continuous: Duration) {
        let mut guard = self.state.lock().unwrap();
        guard.0 += awake;
        guard.1.awake = guard.1.awake.saturating_add(awake);
        guard.1.continuous = guard.1.continuous.saturating_add(continuous);
    }
}

impl RuntimeClock for FakeClock {
    fn instant(&self) -> Instant {
        self.state.lock().unwrap().0
    }

    fn sample(&self) -> morino_ui_core::runtime::clock::ClockSample {
        self.state.lock().unwrap().1
    }
}

pub(in crate::runtime) fn worker() -> Worker {
    worker_with_clock(Arc::new(SystemClock))
}

pub(in crate::runtime) fn worker_with_clock(clock: Arc<dyn RuntimeClock>) -> Worker {
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::default(),
        ui_wake: Arc::default(),
        client_directory: PathBuf::new(),
    };
    let (_, workspace_runtime) = WorkspaceRuntime::install(&env, Default::default());
    let initial_sample = clock.sample();
    Worker {
        backend: BackendOwner::new(LocalProfile::attach(PathBuf::new()), PathBuf::new()),
        daemons: daemons::DaemonPool::default(),
        actions: Arc::default(),
        platform_signals: Arc::default(),
        bg_epoch: Arc::default(),
        background_generation: 0,
        background_state: BackgroundLifecycle::Foreground,
        background_readonly: false,
        clock,
        latest: Arc::default(),
        ui_wake: env.ui_wake,
        request: env.request,
        stop: env.stop,
        observation: None,
        observation_incarnation: 0,
        has_observed_content: false,
        model: Snapshot::connecting(1),
        reconnect: ReconnectState::default(),
        observation_retry: ReconnectState::default(),
        policy: PlatformSyncPolicy::desktop(),
        activity: ClientActivityMode::ForegroundActive,
        last_ui_activity: ClientActivityMode::ForegroundActive,
        sleep_detector: SleepGapDetector::with_sample(initial_sample),
        away_since: None,
        last_revalidate: None,
        last_network: None,
        recovery_started: None,
        primary_wake_verified_seq: 0,
        retained_hints: Vec::new(),
        retained_service: None,
        retain_content: false,
        pane_intents: mpsc::sync_channel(1).1,
        project_roots: mpsc::sync_channel(1).1,
        workspace_runtime: Some(workspace_runtime),
        workspace_lanes: Arc::default(),
        surface_mutations: Arc::default(),
        locale: Arc::new(Mutex::new(SupportedLocale::default())),
        locale_applied: SupportedLocale::default(),
        presentation: Arc::default(),
        tasks: TaskRunner::default(),
        task_outcomes: Arc::default(),
        prewarm: Default::default(),
        prewarm_window_ready: Arc::default(),
    }
}
