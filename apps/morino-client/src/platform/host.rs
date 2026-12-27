//! Host rendering profile: the costs each platform host imposes, as `cfg`.
//!
//! Which host runs is chosen at build time (`appkit`, the default, or `gpui`;
//! `gpui` wins when both are on, as `main.rs` picks it). Nothing else in this
//! crate may test the feature directly: a behavior that only pays off on one
//! host is decided here once, so UI code stays host-neutral and the difference
//! is auditable in one file.
//!
//! The two hosts differ in what a window-resize step costs:
//!
//! - `appkit` lays the tree out on an engine thread and blocks the main thread
//!   for up to 16 ms on every step (`nsh-platform-macos` `Surface::resized` ->
//!   `await_layout`), then applies the batch, and it draws text with CoreText
//!   into per-layer backing stores;
//! - `gpui` lays out in-process and paints on the GPU.
//!
//! So on `appkit` a fractional geometry change is expensive out of all
//! proportion to what it shows: it invalidates every consumer of the shell
//! projection, and each of those invalidations is one more subtree, text
//! layout and backing store inside that 16 ms round trip. Whole points are also
//! what an AppKit surface can draw without subpixel seams, so snapping there
//! costs no fidelity.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use morino_ui_kit::viewport::Viewport;
use nsh_core::prelude::*;

/// The rendering profile TSX and kit consumers use to choose geometry and
/// resize policies without naming a host feature themselves.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct HostProfile {
    /// Active render host (`appkit`, `gpui`, or `ios`).
    pub host: String,
    /// Whole-point granularity continuous shell geometry resolves to (`0` = exact).
    pub geometry_quantum: f32,
    /// Whether expensive native work defers until a live resize settles.
    pub live_resize_deferral: bool,
}

/// Resolves the compile-time host profile.
pub(crate) fn profile() -> HostProfile {
    let host = if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(feature = "gpui") {
        "gpui"
    } else {
        "appkit"
    };
    let appkit = cfg!(all(target_os = "macos", not(feature = "gpui")));
    HostProfile {
        host: host.to_owned(),
        geometry_quantum: if appkit { 1.0 } else { 0.0 },
        live_resize_deferral: appkit,
    }
}

/// A layout step this soon after the previous one, with a different size, is a
/// window drag rather than an ordinary relayout.
const DRAG_STEP: Duration = Duration::from_millis(32);
/// Silence this long after the last step ends the drag.
const DRAG_SETTLE: Duration = Duration::from_millis(120);

/// The granularity continuous shell geometry resolves to.
///
/// Applied to the width-derived values that have no pixel meaning of their own
/// (`navigation_width`, `inspector_width`, `inset`): the shell projection is a
/// `Memo`, and a `Memo` propagates only when its value differs, so sub-quantum
/// window-resize steps stop re-rendering every drawer, header and pane inset.
/// Breakpoints are never resolved through this: they stay exact.
pub(crate) fn shell_geometry(value: f32) -> f32 {
    // In-process layout over a GPU painter: a fractional step costs only what
    // it shows, so the shell tracks a drag exactly.
    #[cfg(feature = "gpui")]
    return value;

    // An engine-thread layout the main thread waits on, and text drawn into per
    // layer backing stores: a sub-point change of a drawer width or an inset
    // must never reach the projection. A value that is not a number is handed
    // on unchanged: a caller's guard, not a geometry decision, decides what a
    // broken measurement shows.
    #[cfg(not(feature = "gpui"))]
    return if value.is_finite() {
        value.round()
    } else {
        value
    };
}

/// Installs this host's answers for window-derived geometry.
///
/// The GPUI host installs nothing: it lays out in-process and paints on the
/// GPU, so the theme's own defaults (exact, never live) are what it can afford,
/// and `length` stays a plain pass-through there.
pub(crate) fn install(viewport: Viewport) {
    #[cfg(feature = "gpui")]
    drop(viewport);

    #[cfg(not(feature = "gpui"))]
    viewport.install();
}

/// Whether the window is being dragged, inferred from how the shell is measured.
///
/// The app layer has no `inLiveResize`: a drag is two layout steps inside
/// [`DRAG_STEP`] whose measured size changed, and it ends after [`DRAG_SETTLE`]
/// of silence. Work that only has to land at the size the drag ends on (a PTY
/// resize, a native editor's measurement) reads
/// `morino_ui_kit::viewport::live_resize` and waits for it to clear.
#[derive(Clone)]
pub(crate) struct Drag(Rc<DragState>);

struct DragState {
    live: Signal<bool>,
    /// The last step's size and time.
    last: Cell<Option<((f32, f32), Instant)>>,
    /// When the quiet period that ends the drag expires.
    settle_at: Cell<Option<Instant>>,
    /// One watcher per drag, not one per step.
    watching: Cell<bool>,
}

impl Drag {
    /// Creates the state, installs it as the host viewport (`length` here is
    /// the same [`shell_geometry`] the shell projection uses), and returns its
    /// handle for the shell to feed.
    pub(crate) fn install() -> Self {
        let drag = Self(Rc::new(DragState {
            live: signal(false),
            last: Cell::new(None),
            settle_at: Cell::new(None),
            watching: Cell::new(false),
        }));
        let live = drag.0.live;
        install(Viewport::new(shell_geometry, move || live.get()));
        drag
    }

    /// Creates the drag state without installing the kit viewport context.
    pub(crate) fn headless() -> Self {
        Self(Rc::new(DragState {
            live: signal(false),
            last: Cell::new(None),
            settle_at: Cell::new(None),
            watching: Cell::new(false),
        }))
    }

    /// The shared live-resize signal for TSX consumers.
    pub(crate) fn live(&self) -> Signal<bool> {
        self.0.live
    }

    /// One layout pass of the shell, at the size it was measured at.
    pub(crate) fn beat(&self, size: (f32, f32), now: Instant) {
        let previous = self.0.last.replace(Some((size, now)));
        // A settled resize and a relayout at the same size are not drag steps:
        // only a size that changed within [`DRAG_STEP`] is.
        let Some((previous_size, at)) = previous else {
            return;
        };
        if previous_size == size || now.duration_since(at) >= DRAG_STEP {
            return;
        }
        self.0.settle_at.set(Some(now + DRAG_SETTLE));
        if !self.0.live.get_untracked() {
            self.0.live.set(true);
        }
        if !self.0.watching.replace(true) {
            let this = self.clone();
            spawn(async move { this.settle().await });
        }
    }

    /// Waits out the quiet period, sleeping again whenever a step extends it,
    /// then ends the drag. The handle it holds keeps the state alive.
    async fn settle(self) {
        loop {
            tokio::time::sleep(DRAG_SETTLE).await;
            match self.0.settle_at.get() {
                Some(at) if Instant::now() < at => continue,
                _ => break,
            }
        }
        self.0.settle_at.set(None);
        self.0.watching.set(false);
        if self.0.live.get_untracked() {
            self.0.live.set(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::shell_geometry;

    #[test]
    fn shell_geometry_is_idempotent() {
        for value in [0.0, 0.5, 12.4, 262.5, -3.0] {
            let snapped = shell_geometry(value);
            assert_eq!(shell_geometry(snapped), snapped, "{value} is stable");
        }
    }

    #[test]
    fn a_broken_measurement_is_not_invented() {
        assert!(shell_geometry(f32::NAN).is_nan(), "NaN stays NaN");
        assert_eq!(shell_geometry(f32::INFINITY), f32::INFINITY);
    }

    #[test]
    fn host_profile_matches_compile_host_geometry() {
        let profile = super::profile();
        #[cfg(feature = "gpui")]
        {
            assert_eq!(profile.host, "gpui");
            assert_eq!(profile.geometry_quantum, 0.0);
            assert!(!profile.live_resize_deferral);
        }
        #[cfg(not(feature = "gpui"))]
        {
            assert_eq!(
                profile.host,
                if cfg!(target_os = "ios") {
                    "ios"
                } else {
                    "appkit"
                }
            );
            assert_eq!(
                profile.geometry_quantum,
                if cfg!(target_os = "ios") { 0.0 } else { 1.0 }
            );
            assert_eq!(profile.live_resize_deferral, !cfg!(target_os = "ios"));
        }
    }

    /// Consecutive resize steps inside one quantum: the AppKit host reads them
    /// as one value, so a `Memo` of it does not propagate; the GPUI host keeps
    /// every step, which its in-process layout can afford.
    #[test]
    fn resize_steps_resolve_per_host() {
        let base = shell_geometry(1440.0);
        let steps = [0.1, 0.25, 0.4];

        #[cfg(not(feature = "gpui"))]
        for step in steps {
            assert_eq!(
                shell_geometry(1440.0 + step),
                base,
                "a +{step} step keeps the value"
            );
        }
        #[cfg(feature = "gpui")]
        for step in steps {
            assert_ne!(
                shell_geometry(1440.0 + step),
                base,
                "a +{step} step keeps its own value"
            );
        }
        // A whole point of a drawer width is a real change on both hosts.
        assert_ne!(shell_geometry(1445.0), base);
    }
}
