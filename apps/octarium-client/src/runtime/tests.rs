//! In-crate fixtures for client workspace and daemon management tests.
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64},
        mpsc,
    },
};

use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_core::runtime::{
    activity::{ClientActivityMode, PlatformSyncPolicy},
    clock::SleepGapDetector,
    worker::RuntimeEnv,
};

use super::*;
use crate::management::LocalProfile;

mod rename;

pub(in crate::runtime) fn worker() -> Worker {
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::default(),
        ui_wake: Arc::default(),
        client_directory: PathBuf::new(),
    };
    let (_, workspace_runtime) = WorkspaceRuntime::install(&env, Default::default());
    Worker {
        backend: BackendOwner::new(LocalProfile::attach(PathBuf::new()), PathBuf::new()),
        daemons: daemons::DaemonPool::default(),
        actions: Arc::default(),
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
        sleep_detector: SleepGapDetector::new(),
        away_since: None,
        last_revalidate: None,
        park_deadline: None,
        parked: false,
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
