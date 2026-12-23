use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

/// Test-only per-session observations and timing samples. Active renders are
/// read through the retained resource's metric in both build modes.
#[derive(Debug, Default)]
pub struct PerformanceCounters {
    pub notifications: Cell<usize>,
    pub active_renders: Cell<usize>,
    pub inactive_renders: Cell<usize>,
    pub scroller_updates: Cell<usize>,
    pub row_projections: Cell<usize>,
    pub render_durations: RefCell<Vec<Duration>>,
    pub row_durations: RefCell<Vec<Duration>>,
}

pub struct RenderSample {
    counters: Rc<PerformanceCounters>,
    started: Instant,
}

impl RenderSample {
    pub fn new(counters: Rc<PerformanceCounters>) -> Self {
        Self {
            counters,
            started: Instant::now(),
        }
    }
}

impl Drop for RenderSample {
    fn drop(&mut self) {
        self.counters
            .render_durations
            .borrow_mut()
            .push(self.started.elapsed());
    }
}
