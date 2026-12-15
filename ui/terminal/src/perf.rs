//! Opt-in, content-free frame-cost counters for the native terminal bridge.
//!
//! `OCTARIUM_TERMINAL_PERF=1` is captured once, exactly like
//! [`crate::memory::enabled`]. Disabled counters are never incremented and no
//! report is printed. Enabled numbers are process-wide deltas between reports
//! and contain counts and milliseconds only: never terminal text, titles, paths,
//! input or PTY bytes.
//!
//! These counters decide where cost is spent; they do not prove pixels, input
//! latency or compositor behaviour. A pixel or native claim still needs its own
//! acceptance evidence. See the terminal bridge measurement plan.
use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_sync::PoisonExt;

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("OCTARIUM_TERMINAL_PERF").is_some_and(|v| v == "1"))
}

/// Restores the pre-measurement polling behavior for one comparison run:
/// the 100 ms `observeFocus` command, whole-view invalidation on every frame,
/// a 16 ms drain for a parked pane, and the 16/16 ms tab and measure polls.
///
/// `OCTARIUM_TERMINAL_LEGACY_POLLS=1` selects it. It exists so before/after
/// numbers come from the same build and the same window; it is not a supported
/// mode and no behavior may be added behind it.
pub fn legacy() -> bool {
    static LEGACY: OnceLock<bool> = OnceLock::new();
    *LEGACY.get_or_init(|| {
        std::env::var_os("OCTARIUM_TERMINAL_LEGACY_POLLS").is_some_and(|v| v == "1")
    })
}

/// Verbose, content-free bridge tracing for one diagnostic run.
///
/// `OCTARIUM_TERMINAL_TRACE=1` logs agent observation transitions and the
/// presence of program metadata; it never logs terminal text, titles, paths or
/// input. Use it to tell "the daemon reports no agent" from "the tab does not
/// draw it".
pub fn trace() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("OCTARIUM_TERMINAL_TRACE").is_some_and(|v| v == "1"))
}

/// One counted bridge event. Variants are stable enough to read in a log line;
/// add new ones at the end so existing reports keep their shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Counter {
    /// NSH render passes reaching the retained Dock host (a scene-render proxy).
    SceneRender = 0,
    /// A delivered frame replaced the retained grid frame.
    FrameApply,
    /// A delivered frame resolved to the frame already retained.
    FrameUnchanged,
    /// An applied frame invalidated only its changed rows.
    DirtyRows,
    /// An applied frame invalidated the whole view.
    FullInvalidation,
    /// One AppKit `drawRect` of the retained frame.
    Draw,
    /// One paint mask rebuild for the native surface.
    MaskRebuild,
    /// One mask teardown (no partial geometry).
    MaskClear,
    /// One native placement update (`setFrame`/visibility pass).
    Place,
    /// One `gpuiLayout` prop evaluation.
    LayoutProp,
    /// One measured-bounds poll tick.
    MeasureTick,
    /// One measured-bounds poll that produced a value.
    MeasureResolved,
    /// One terminal-binding poll tick.
    BindingsTick,
    /// One tab agent poll tick.
    AgentTick,
    /// One observation poll tick.
    PollTick,
    /// One observation poll that applied a changed update.
    PollApplied,
    /// One explicit `observeFocus` command.
    ObserveFocus,
    /// One key encoding path.
    Key,
    /// One wheel/mouse report path.
    Pointer,
    /// One sixel image sequence consumed before the parser.
    ImageSixel,
    /// One kitty graphics sequence consumed before the parser.
    ImageKitty,
    /// One iTerm2 inline image sequence consumed before the parser.
    ImageIterm2,
    /// One OSC 52 write a program asked the system clipboard to take.
    ClipboardStore,
    /// One OSC 52 read request refused.
    ClipboardLoadDenied,
}

const COUNTERS: usize = Counter::ClipboardLoadDenied as usize + 1;

const LABELS: [&str; COUNTERS] = [
    "scene",
    "frame",
    "same",
    "dirty",
    "full",
    "draw",
    "mask",
    "mask_clr",
    "place",
    "layout",
    "measure",
    "measure_ok",
    "bindings",
    "agent",
    "poll",
    "poll_ok",
    "observe",
    "key",
    "pointer",
    "sixel",
    "kitty",
    "iterm2",
    "osc52_store",
    "osc52_load_denied",
];

static COUNTS: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];
static MICROS: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];

/// Count one event. Cheap enough for a paint path when disabled (one branch).
pub fn count(counter: Counter) {
    if !enabled() {
        return;
    }
    COUNTS[counter as usize].fetch_add(1, Ordering::Relaxed);
}

/// Count one event and add its elapsed time to the counter's microsecond total.
pub fn timing(counter: Counter, elapsed: Duration) {
    if !enabled() {
        return;
    }
    let index = counter as usize;
    COUNTS[index].fetch_add(1, Ordering::Relaxed);
    MICROS[index].fetch_add(
        u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    counts: [u64; COUNTERS],
    micros: [u64; COUNTERS],
}

impl Snapshot {
    pub fn count(&self, counter: Counter) -> u64 {
        self.counts[counter as usize]
    }

    pub fn micros(&self, counter: Counter) -> u64 {
        self.micros[counter as usize]
    }

    /// Counts since `earlier`; a counter that wrapped reports its current value.
    pub fn since(&self, earlier: &Snapshot) -> Snapshot {
        let mut next = Snapshot::default();
        for index in 0..COUNTERS {
            next.counts[index] = self.counts[index].saturating_sub(earlier.counts[index]);
            next.micros[index] = self.micros[index].saturating_sub(earlier.micros[index]);
        }
        next
    }
}

pub fn snapshot() -> Snapshot {
    let mut next = Snapshot::default();
    for index in 0..COUNTERS {
        next.counts[index] = COUNTS[index].load(Ordering::Relaxed);
        next.micros[index] = MICROS[index].load(Ordering::Relaxed);
    }
    next
}

/// One line for the enabled report: counts, and milliseconds for timed counters.
pub fn line(elapsed: Duration, delta: &Snapshot) -> String {
    let mut text = format!("terminal-perf dt={:.2}s", elapsed.as_secs_f64());
    for index in 0..COUNTERS {
        let label = LABELS[index];
        let count = delta.counts[index];
        let micros = delta.micros[index];
        if micros > 0 && count > 0 {
            let mean = micros as f64 / count as f64 / 1000.0;
            text.push_str(&format!(" {label}={count} {label}_ms={mean:.2}"));
        } else {
            text.push_str(&format!(" {label}={count}"));
        }
    }
    text
}

/// Print one delta report when enabled and enough time passed. Returns whether
/// a line was printed. Call from one owner per window, never per terminal.
pub fn report() -> bool {
    if !enabled() {
        return false;
    }
    static LAST: Mutex<Option<(Instant, Snapshot)>> = Mutex::new(None);
    let now = Instant::now();
    let current = snapshot();
    let mut last = LAST.lock_or_recover();
    let delta = match last.as_ref() {
        Some((at, earlier)) if now.duration_since(*at) < Duration::from_secs(5) => return false,
        Some((at, earlier)) => (now.duration_since(*at), current.since(earlier)),
        None => (Duration::ZERO, current),
    };
    *last = Some((now, current));
    // Explicit developer diagnostic: fixed numeric counters only.
    eprintln!("{}", line(delta.0, &delta.1));
    true
}

/// Reset every counter. Only for an explicit measurement boundary or a test.
pub fn reset() {
    for index in 0..COUNTERS {
        COUNTS[index].store(0, Ordering::Relaxed);
        MICROS[index].store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_names_every_counter_once() {
        let mut counts = [0; COUNTERS];
        counts[Counter::Draw as usize] = 4;
        let mut micros = [0; COUNTERS];
        micros[Counter::Draw as usize] = 8_000;
        let delta = Snapshot { counts, micros };
        let text = line(Duration::from_millis(5_000), &delta);
        assert!(text.starts_with("terminal-perf dt=5.00s "));
        assert!(text.contains(" draw=4 draw_ms=2.00 "));
        for label in LABELS {
            assert_eq!(
                text.matches(&format!(" {label}=")).count(),
                1,
                "{label} appears once"
            );
        }
    }

    #[test]
    fn since_subtracts_without_underflow() {
        let mut earlier = Snapshot::default();
        earlier.counts[Counter::Draw as usize] = 9;
        let mut current = Snapshot::default();
        current.counts[Counter::Draw as usize] = 4;
        assert_eq!(current.since(&earlier).count(Counter::Draw), 0);
        current.counts[Counter::Draw as usize] = 12;
        assert_eq!(current.since(&earlier).count(Counter::Draw), 3);
    }

    #[test]
    fn disabled_counters_stay_zero() {
        // The enabled flag is captured once per process and tests do not set it.
        if enabled() {
            return;
        }
        reset();
        count(Counter::Draw);
        timing(Counter::MaskRebuild, Duration::from_millis(3));
        assert_eq!(snapshot().count(Counter::Draw), 0);
        assert_eq!(snapshot().count(Counter::MaskRebuild), 0);
    }
}
