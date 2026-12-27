//! Presentation-only viewport navigation state shared by the message owner and
//! the NSH reading surface. Row identities are namespaced projections, never
//! execution or history authority.

use std::{
    sync::{Arc, Weak},
    time::Instant,
};

use crate::message::rows::{RowId, TranscriptRow};

/// A scroll anchor inside one projected row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportAnchor {
    pub row: RowId,
    pub intra: f32,
}

/// A bounded sample of the rendered viewport, not a request to move it.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportSample {
    pub anchor: ViewportAnchor,
    pub visible: Vec<RowId>,
    pub following: bool,
}

pub const MAX_VIEWPORT_ROWS: usize = 128;

/// The exact publication sampled by the view, without keeping its rows alive.
#[derive(Clone, Debug)]
pub struct PublishedProjection(Weak<Vec<TranscriptRow>>);

impl PublishedProjection {
    pub fn new(rows: &Arc<Vec<TranscriptRow>>) -> Self {
        Self(Arc::downgrade(rows))
    }

    pub fn matches(&self, rows: &Arc<Vec<TranscriptRow>>) -> bool {
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(rows))
    }
}

impl PartialEq for PublishedProjection {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PublishedProjection {}

/// One logical navigation request.
#[derive(Clone, Debug)]
pub enum Navigation {
    Viewport {
        sample: ViewportSample,
        projection: PublishedProjection,
        /// Start of native measurement, fenced by the current visible interval.
        measured_at: Instant,
    },
    Follow(bool),
    JumpLatest,
}

/// A navigation request fenced by its reading namespace and a monotonic
/// per-owner sequence.
#[derive(Clone, Debug)]
pub struct NavigationIntent {
    pub namespace: u64,
    /// Stale asynchronous measurements cannot win.
    pub sequence: u64,
    pub action: Navigation,
}

/// Timeouts preserve a valid bookmark; reopening the reading can try again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookmarkFailure {
    Unresolved,
    TimedOut,
}

/// Published navigation state for one reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavigationView {
    pub anchor: Option<ViewportAnchor>,
    pub following: bool,
    pub latest_revision: u64,
}

impl Default for NavigationView {
    fn default() -> Self {
        Self {
            anchor: None,
            following: true,
            latest_revision: 0,
        }
    }
}
