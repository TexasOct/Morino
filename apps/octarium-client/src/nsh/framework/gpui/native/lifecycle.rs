//! Opt-in numeric lifecycle ledger, not an IOSurface allocation measurement.
//! No native identifiers, input contents, per-placement logging or owner retention.
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(crate) enum Event {
    HostCreated,
    HostDropped,
    SurfaceCreated,
    SurfaceDropped,
    RemovalScheduled,
    Removed,
    RemoveFailed,
    WindowUnavailable,
}

#[derive(Default)]
pub(crate) struct Ledger([AtomicU64; 8]);

impl Ledger {
    pub(crate) fn record(&self, event: Event) {
        self.0[event as usize].fetch_add(1, Ordering::Relaxed);
    }

    /// Independent cumulative reads: a concurrent transition may straddle them.
    pub(crate) fn snapshot(&self) -> [u64; 8] {
        std::array::from_fn(|i| self.0[i].load(Ordering::Relaxed))
    }
}

static LEDGER: Ledger = Ledger([
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
]);

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("OCTARIUM_NATIVE_SURFACE_MEMORY").is_some_and(|v| v == "1")
    })
}

pub(super) fn record(event: Event) {
    if !enabled() {
        return;
    }
    LEDGER.record(event);
    // Lifecycle only, at most one output per five seconds. Never on draw/placement.
    // A final run() snapshot below flushes transitions inside the last interval.
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let Ok(mut last) = LAST.try_lock() else {
        return;
    };
    if last.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
        *last = Some(Instant::now());
        report();
    }
}

pub(crate) fn report() {
    if !enabled() {
        return;
    }
    let [hc, hd, sc, sd, scheduled, removed, failed, unavailable] = LEDGER.snapshot();
    eprintln!(
        "native-surface-memory host_created={hc} host_dropped={hd} surface_created={sc} surface_dropped={sd} removal_scheduled={scheduled} removed={removed} remove_failed={failed} window_unavailable={unavailable} pending={} non_atomic=true backing_bytes=unknown",
        scheduled.saturating_sub(removed.saturating_add(failed).saturating_add(unavailable)),
    );
}
