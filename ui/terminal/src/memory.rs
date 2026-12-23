//! Opt-in, content-free capacity diagnostics, not a heap profiler.
//!
//! `MORINO_TERMINAL_MEMORY=1` is captured once. Disabled observers do not scan
//! cells or collect samples. Enabled controller samples are at most once per
//! five seconds; [`snapshot`] never acquires an emulator lock. See the terminal
//! memory measurement plan for exclusions and source/version evidence.
use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

use alacritty_terminal::{Term, event::EventListener, grid::Dimensions, term::cell::Cell};
use octarium_sync::PoisonExt;

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MORINO_TERMINAL_MEMORY").is_some_and(|v| v == "1"))
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GridMemory {
    pub rows: usize,
    pub columns: usize,
    pub history_rows: usize,
    pub logical_cell_bytes_estimate: usize,
}

impl GridMemory {
    pub(crate) fn of<T: EventListener>(term: &Term<T>) -> Self {
        let grid = term.grid();
        Self {
            rows: grid.screen_lines(),
            columns: grid.columns(),
            history_rows: grid.history_size(),
            // Public Dimensions only. Not raw storage capacity, and not a claim
            // about inactive grid, Row spare capacity or CellExtra allocations.
            logical_cell_bytes_estimate: grid
                .total_lines()
                .saturating_mul(grid.columns())
                .saturating_mul(std::mem::size_of::<Cell>()),
        }
    }
}

pub(crate) struct ControllerMemory {
    pub sampled_at: Instant,
    pub display_active: bool,
    pub grid: GridMemory,
    pub capture_vec_capacity_bytes: usize,
    pub parser_sync_pending_bytes: usize,
    pub parser_present: bool,
}

#[derive(Default)]
pub struct DisplayMemory {
    pub native: bool,
    pub active: bool,
    pub frame: bool,
    pub vec_capacity_bytes: usize,
    pub text_capacity_bytes: usize,
    pub sampled_at: Option<Instant>,
}

fn controllers() -> &'static Mutex<Vec<Weak<Mutex<ControllerMemory>>>> {
    static REGISTRY: OnceLock<Mutex<Vec<Weak<Mutex<ControllerMemory>>>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}
fn displays() -> &'static Mutex<Vec<Weak<Mutex<DisplayMemory>>>> {
    static REGISTRY: OnceLock<Mutex<Vec<Weak<Mutex<DisplayMemory>>>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

pub(crate) fn register() -> Option<Arc<Mutex<ControllerMemory>>> {
    if !enabled() {
        return None;
    }
    let stats = Arc::new(Mutex::new(ControllerMemory {
        sampled_at: Instant::now() - Duration::from_secs(5),
        display_active: true,
        grid: GridMemory::default(),
        capture_vec_capacity_bytes: 0,
        parser_sync_pending_bytes: 0,
        parser_present: false,
    }));
    let mut registry = controllers().lock_or_recover();
    registry.retain(|entry| entry.strong_count() != 0);
    registry.push(Arc::downgrade(&stats));
    Some(stats)
}

pub fn register_display(native: bool) -> Option<Arc<Mutex<DisplayMemory>>> {
    if !enabled() {
        return None;
    }
    let stats = Arc::new(Mutex::new(DisplayMemory {
        native,
        active: true,
        ..Default::default()
    }));
    let mut registry = displays().lock_or_recover();
    registry.retain(|entry| entry.strong_count() != 0);
    registry.push(Arc::downgrade(&stats));
    Some(stats)
}

/// Aggregate sampled counters. Actual capacities describe Rust Vec/String
/// backing storage only, excluding allocator overhead. Display capacities are
/// sums per reference (mailbox and native can share one Arc), not unique bytes.
/// No IDs, paths, titles, cell strings, chat or input appear in this structure.
#[derive(Debug, Default)]
pub struct MemorySnapshot {
    pub controllers: usize,
    pub display_active_controllers: usize,
    pub native_hosts: usize,
    pub visible_native_hosts: usize,
    pub native_frame_references: usize,
    pub mailbox_frame_references: usize,
    pub active_grid_rows: usize,
    pub active_grid_columns_sum: usize,
    pub active_grid_history_rows: usize,
    pub active_grid_logical_cell_bytes_estimate: usize,
    pub capture_vec_capacity_bytes: usize,
    pub protocol_vec_capacity_bytes_reference_sum: usize,
    pub protocol_text_capacity_bytes_reference_sum: usize,
    pub parser_sync_pending_bytes: usize,
    /// Version-specific reservation estimate: VTE 0.15.0 reserves 2 MiB per
    /// Processor. Its private Vec capacity has no supported accessor.
    pub parser_sync_reserved_bytes_estimate: usize,
    pub oldest_controller_sample_ms: u128,
}

pub fn snapshot() -> Option<MemorySnapshot> {
    if !enabled() {
        return None;
    }
    let mut total = MemorySnapshot::default();
    let mut registry = controllers().lock_or_recover();
    registry.retain(|entry| {
        let Some(entry) = entry.upgrade() else {
            return false;
        };
        if let Ok(stats) = entry.try_lock() {
            total.controllers += 1;
            total.display_active_controllers += usize::from(stats.display_active);
            total.active_grid_rows += stats.grid.rows;
            total.active_grid_columns_sum += stats.grid.columns;
            total.active_grid_history_rows += stats.grid.history_rows;
            total.active_grid_logical_cell_bytes_estimate += stats.grid.logical_cell_bytes_estimate;
            total.capture_vec_capacity_bytes += stats.capture_vec_capacity_bytes;
            total.parser_sync_pending_bytes += stats.parser_sync_pending_bytes;
            if stats.parser_present {
                total.parser_sync_reserved_bytes_estimate += 2 << 20;
            }
            total.oldest_controller_sample_ms = total
                .oldest_controller_sample_ms
                .max(stats.sampled_at.elapsed().as_millis());
        }
        true
    });
    drop(registry);
    let mut registry = displays().lock_or_recover();
    registry.retain(|entry| {
        let Some(entry) = entry.upgrade() else {
            return false;
        };
        if let Ok(stats) = entry.try_lock() {
            if stats.native {
                total.native_hosts += 1;
                total.visible_native_hosts += usize::from(stats.active);
                total.native_frame_references += usize::from(stats.frame);
            } else {
                total.mailbox_frame_references += usize::from(stats.frame);
            }
            total.protocol_vec_capacity_bytes_reference_sum += stats.vec_capacity_bytes;
            total.protocol_text_capacity_bytes_reference_sum += stats.text_capacity_bytes;
        }
        true
    });
    Some(total)
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};

    use super::*;
    use crate::runtime::TerminalSize;

    #[test]
    fn registration_and_snapshot_follow_captured_opt_in_without_mutating_environment() {
        let controller = register();
        let display = register_display(true);
        assert_eq!(controller.is_some(), enabled());
        assert_eq!(display.is_some(), enabled());
        assert_eq!(snapshot().is_some(), enabled());
        if let Some(display) = display {
            let weak = Arc::downgrade(&display);
            assert!(display.lock_or_recover().native);
            drop(display);
            assert!(
                weak.upgrade().is_none(),
                "registry never owns display custody"
            );
        }
        if let Some(controller) = controller {
            let weak = Arc::downgrade(&controller);
            drop(controller);
            assert!(
                weak.upgrade().is_none(),
                "registry never owns controller custody"
            );
        }
    }

    #[test]
    fn grid_measurement_is_public_logical_size_not_heap_or_inactive_capacity() {
        let size = TerminalSize {
            rows: 3,
            columns: 8,
            ..Default::default()
        };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"0\r\n1\r\n2\r\n3\r\n4");
        let stats = GridMemory::of(&term);
        assert_eq!((stats.rows, stats.columns, stats.history_rows), (3, 8, 2));
        assert_eq!(
            stats.logical_cell_bytes_estimate,
            5 * 8 * std::mem::size_of::<Cell>()
        );
        assert!(!format!("{stats:?}").contains("01234"));
    }
}
