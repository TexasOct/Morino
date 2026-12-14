//! Physical launch ownership independent of the view that displays it.
use std::{
    path::Path,
    sync::{Arc, Condvar, Mutex},
    time::Instant,
};

use octarium_sync::PoisonExt;

use crate::runtime::{TerminalFactory, TerminalRuntime, TerminalStartError};

struct State<R> {
    logging: Option<(octarium_logging::Logger, octarium_logging::LogContext)>,
    started: Instant,
    result: Option<Result<Arc<R>, String>>,
    no_process: bool,
    closing: bool,
}
pub struct StartSettlement<R: TerminalRuntime>(Arc<(Mutex<State<R>>, Condvar)>);
impl<R: TerminalRuntime> Clone for StartSettlement<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<R: TerminalRuntime> StartSettlement<R> {
    pub fn is_closing(&self) -> bool {
        self.0.0.lock_or_recover().closing
    }
    pub fn is_running(&self) -> bool {
        self.0
            .0
            .lock_or_recover()
            .result
            .as_ref()
            .is_some_and(|result| result.as_ref().is_ok_and(|runtime| !runtime.exited()))
    }
    /// Physical completion is independent of launch/shutdown success.
    pub fn cleanup_finished(&self) -> bool {
        let result = self.0.0.lock_or_recover().result.clone();
        match result {
            Some(Ok(runtime)) => runtime.cleanup_finished(),
            Some(Err(_)) => true,
            None => false,
        }
    }
    pub(crate) fn pending_with_logging(
        logging: Option<(octarium_logging::Logger, octarium_logging::LogContext)>,
    ) -> Self {
        Self(Arc::new((
            Mutex::new(State {
                logging,
                started: Instant::now(),
                result: None,
                no_process: false,
                closing: false,
            }),
            Condvar::new(),
        )))
    }
    #[cfg(test)]
    pub(crate) fn complete(&self, result: Result<Arc<R>, String>) {
        self.complete_classified(result, "unknown", "unknown");
    }
    pub(crate) fn complete_classified(
        &self,
        result: Result<Arc<R>, String>,
        stage: &'static str,
        reason: &'static str,
    ) {
        let mut state = self.0.0.lock_or_recover();
        if state.closing
            && let Ok(runtime) = &result
        {
            runtime.request_shutdown();
        }
        if state.result.is_none()
            && let Some((logger, context)) = &state.logging
        {
            logger.emit(
                if state.closing {
                    &START_CANCELLED
                } else if result.is_ok() {
                    &START_COMPLETED
                } else {
                    &START_FAILED
                },
                context,
                |f| {
                    f.label("stage", stage);
                    f.label(
                        "reason",
                        if state.closing {
                            "cancelled"
                        } else if result.is_ok() {
                            "none"
                        } else {
                            reason
                        },
                    );
                    f.unsigned(
                        "duration_ms",
                        state.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    );
                },
            );
        }
        state.result = Some(result);
        self.0.1.notify_all();
    }
    pub fn request_close(&self) {
        let mut state = self.0.0.lock_or_recover();
        if !state.closing {
            state.closing = true;
            if let Some(Ok(runtime)) = &state.result {
                runtime.request_shutdown();
            }
        }
    }
    /// Blocking worker-only join; timeout retains the original pending result.
    /// A launch error is returned verbatim; success requires actual runtime cleanup.
    pub fn shutdown_until(&self, deadline: Instant) -> Result<(), String> {
        self.request_close();
        let mut state = self.0.0.lock_or_recover();
        while state.result.is_none() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("terminal launch still pending at deadline".into());
            }
            state = self.0.1.wait_timeout(state, remaining).unwrap().0;
        }
        let result = state.result.as_ref().unwrap().clone();
        drop(state);
        result?.shutdown_until(deadline)
    }
    /// Explicit launch: custody exists before the admitted factory runs on its own
    /// thread. Callers poll [`StartSettlement::settled`]; nothing spawns implicitly.
    pub fn launch<F: TerminalFactory<Runtime = R>>(factory: F, root: &Path) -> Self {
        let settlement = Self::pending_with_logging(factory.logging_context());
        let root = root.to_path_buf();
        let started = settlement.clone();
        let spawned = std::thread::Builder::new()
            .name("terminal-launch".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    factory.spawn_classified(&root)
                }))
                .unwrap_or_else(|_| {
                    Err(TerminalStartError::new(
                        "worker",
                        "unknown",
                        "terminal launch panicked".into(),
                    ))
                });
                match result {
                    Ok(runtime) => started.complete_classified(Ok(runtime), "spawn", "none"),
                    Err(error) => {
                        if error.proves_no_process() {
                            started.0.0.lock_or_recover().no_process = true;
                        }
                        let (stage, reason) = (error.stage(), error.reason());
                        started.complete_classified(Err(error.into_detail()), stage, reason);
                    }
                }
            });
        if spawned.is_err() {
            settlement.complete_classified(
                Err("terminal launch worker is unavailable".into()),
                "worker",
                "io",
            );
        }
        settlement
    }
    /// The original launch result once it settled. Reading never consumes it, so
    /// cleanup custody stays with this settlement.
    pub fn settled(&self) -> Option<Result<Arc<R>, String>> {
        self.0.0.lock_or_recover().result.clone()
    }
    pub(crate) fn proves_no_process(&self) -> bool {
        self.0.0.lock_or_recover().no_process
    }
    pub fn is_settled(&self) -> bool {
        self.0.0.lock_or_recover().result.is_some()
    }
}

const FIELDS: &[octarium_logging::FieldSpec] = &[
    octarium_logging::FieldSpec::new(
        "stage",
        octarium_logging::FieldKind::Label(&[
            "unknown",
            "admission",
            "environment",
            "account_lookup",
            "process_identity",
            "openpty",
            "reader",
            "writer",
            "pipe_setup",
            "spawn",
            "worker",
            "adoption",
        ]),
    ),
    octarium_logging::FieldSpec::new(
        "reason",
        octarium_logging::FieldKind::Label(&[
            "none",
            "cancelled",
            "unknown",
            "denied",
            "missing",
            "io",
            "rejected",
            "unavailable",
            "invalid",
            "unsupported",
        ]),
    ),
    octarium_logging::FieldSpec::new("duration_ms", octarium_logging::FieldKind::Unsigned),
];
static START_COMPLETED: octarium_logging::EventSpec = octarium_logging::EventSpec::new(
    "octarium::terminal",
    octarium_logging::Level::Debug,
    "terminal.start.completed",
    "Original terminal launch completed",
    FIELDS,
);
static START_FAILED: octarium_logging::EventSpec = octarium_logging::EventSpec::new(
    "octarium::terminal",
    octarium_logging::Level::Error,
    "terminal.start.failed",
    "Original terminal launch failed",
    FIELDS,
);
static START_CANCELLED: octarium_logging::EventSpec = octarium_logging::EventSpec::new(
    "octarium::terminal",
    octarium_logging::Level::Info,
    "terminal.start.cancelled",
    "Original terminal launch retired before adoption",
    FIELDS,
);
pub static INVENTORY: &[&octarium_logging::EventSpec] =
    &[&START_COMPLETED, &START_FAILED, &START_CANCELLED];
#[cfg(test)]
mod logging_tests {
    #[test]
    fn inventory_valid() {
        octarium_logging::validate_inventory(super::INVENTORY).unwrap();
    }
}

#[cfg(test)]
mod capture_tests {
    #[test]
    fn cancelled_start_and_duplicate_completion_are_not_generic_errors() {
        let root = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            octarium_logging::LoggingOptions::new()
                .with_directory(root.path())
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        let settlement =
            super::StartSettlement::<crate::test_support::Fixture>::pending_with_logging(Some((
                logger.clone(),
                Default::default(),
            )));
        settlement.request_close();
        settlement.complete(Err("PRIVATE_ERROR_SENTINEL".into()));
        settlement.complete(Err("PRIVATE_LATE_SENTINEL".into()));
        assert!(settlement.cleanup_finished());
        assert!(
            guard
                .shutdown(std::time::Duration::from_millis(500))
                .is_completed()
        );
        let mut events = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!text.contains("PRIVATE_"));
                if path.extension().unwrap() == "jsonl" {
                    events.extend(
                        text.lines()
                            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                    );
                }
            }
        }
        assert_eq!(
            events
                .iter()
                .filter(|r| r["event"] == "terminal.start.cancelled")
                .count(),
            1
        );
        assert!(!events.iter().any(|r| r["event"] == "terminal.start.failed"));
    }
}
