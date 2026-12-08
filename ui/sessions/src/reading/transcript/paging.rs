//! History demand, scroll classification and prepend anchoring.
use nsh_core::prelude::{Points, Size};
use octarium_ui_message::rows::{RowId, TranscriptRow};
use octarium_ui_theme::style::space;

use super::HistoryLoad;

/// Scroll offsets up to the list's top padding (`space::LG`) are within the
/// top-edge zone where row 0 starts below the viewport top. Add 1 pt slack for
/// floating-point rounding and layout boundaries.
pub(super) const TOP_EDGE_OFFSET: f32 = space::LG + 1.0;

/// Prefetch the next newer sliding-window chunk once the reader approaches
/// within this many rows of the `SessionHistoryGap` boundary.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScrollGeometry {
    pub content: Size<Points>,
    pub viewport: Size<Points>,
    pub zoom_scale: f32,
}

/// Whether an `on_scroll` offset change reflects genuine user/input motion
/// rather than viewport resizing, native above-viewport height-measurement
/// `ScrollBy` compensation, or shrinking content clamping the bottom edge.
pub(super) fn is_user_scroll_move(
    previous: Option<ScrollGeometry>,
    current: ScrollGeometry,
    old_y: f32,
    new_y: f32,
) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    let delta_y = new_y - old_y;
    if delta_y.abs() <= f32::EPSILON {
        return false;
    }
    if previous.viewport != current.viewport
        || (previous.zoom_scale - current.zoom_scale).abs() > f32::EPSILON
    {
        return false;
    }
    let delta_h = current.content.height.0 - previous.content.height.0;
    let remaining = current.content.height.0 - current.viewport.height.0 - new_y;
    let pure_compensation = delta_h.abs() > 0.5 && (delta_y - delta_h).abs() <= 1.0;
    let bottom_clamped =
        delta_h < -0.5 && delta_y < 0.0 && remaining <= 1.0 && delta_y >= delta_h - 1.0;
    !pure_compensation && !bottom_clamped
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PageDirection {
    Earlier,
    Newer,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct EdgeAnchor {
    pub row: RowId,
    /// First source key of `row` so an activity group that merges across a page
    /// boundary (changing its header `RowId`) still resolves to the merged row.
    pub source: Option<(u64, u64)>,
    /// Next row after `row` before the splice as a final fallback if `row`
    /// disappeared without a matching source.
    pub next_row: Option<RowId>,
    pub intra: f32,
    pub scroll_y: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Prepend {
    pub id: u64,
    pub direction: PageDirection,
    pub fence: DemandFence,
    pub anchor: Option<EdgeAnchor>,
    pub first_row: Option<EdgeAnchor>,
    pub retrying_failure: bool,
}

pub(super) fn edge_anchor_at(
    rows: &[TranscriptRow],
    index: usize,
    intra: f32,
    scroll_y: f32,
) -> Option<EdgeAnchor> {
    let row = rows.get(index)?;
    Some(EdgeAnchor {
        row: row.id,
        source: row.sources.first().copied(),
        next_row: rows.get(index + 1).map(|next| next.id),
        intra,
        scroll_y,
    })
}

pub(super) fn visible_edge_anchor(
    rows: &[TranscriptRow],
    viewable: Option<(usize, usize)>,
    scroll_y: f32,
) -> Option<EdgeAnchor> {
    if at_top_edge(scroll_y) {
        edge_anchor_at(rows, 0, top_edge_intra(scroll_y), scroll_y.max(0.0))
    } else {
        let index = viewable.map_or(0, |(start, _)| start);
        edge_anchor_at(rows, index, 0.0, scroll_y)
    }
}

pub(super) fn resolve_anchor_index(rows: &[TranscriptRow], anchor: EdgeAnchor) -> Option<usize> {
    rows.iter()
        .position(|row| row.id == anchor.row)
        .or_else(|| {
            anchor
                .source
                .and_then(|source| rows.iter().position(|row| row.sources.contains(&source)))
        })
        .or_else(|| {
            anchor
                .next_row
                .and_then(|next| rows.iter().position(|row| row.id == next))
        })
}

pub(super) fn at_top_edge(scroll_y: f32) -> bool {
    scroll_y <= TOP_EDGE_OFFSET
}

/// Exact intra-row offset of row 0 when the outer scroll is within the top edge
/// zone (`scroll_y <= space::LG`). Matches `ListState::scroll_position()` for a
/// parent-viewport list starting at `outer_start = space::LG`.
pub(super) fn top_edge_intra(scroll_y: f32) -> f32 {
    scroll_y.max(0.0) - space::LG
}

/// Negative overscroll rebound (e.g. macOS rubber-band returning from `-20` to
/// `0`) increases `y`, but is not a downward reading reversal.
pub(super) fn is_downward_reversal(old_y: f32, new_y: f32) -> bool {
    new_y > old_y && new_y > 1.0
}

pub(super) fn can_request(
    has_earlier: bool,
    load: Option<HistoryLoad>,
    explicit_retry: bool,
) -> bool {
    has_earlier
        && !load.is_some_and(|load| {
            load.is_loading() || (!explicit_retry && matches!(load, HistoryLoad::Failed(_)))
        })
}

/// NSH does not expose wheel gesture phases. Group upward input by idle
/// gap, including ticks received during I/O. Page revisions never re-arm it.
#[derive(Default)]
pub(super) struct UpwardBurst {
    last: Option<std::time::Instant>,
    id: u64,
    consumed: Option<u64>,
}

impl UpwardBurst {
    pub fn observe(&mut self, now: std::time::Instant) {
        if self
            .last
            .is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_millis(250))
        {
            self.id = self.id.wrapping_add(1);
        }
        self.last = Some(now);
    }

    pub fn reverse(&mut self) {
        self.last = None;
    }

    pub fn available(&self) -> bool {
        self.last.is_some() && self.consumed != Some(self.id)
    }

    pub fn consume_current(&mut self) {
        self.consumed = Some(self.id);
    }

    /// Leaving the trigger edge (for instance after a prepended page moves the
    /// viewport away from the top) arms the next approach even within a single
    /// continuous scroll gesture.
    pub fn leave_edge(&mut self) {
        self.consumed = None;
    }
}

/// Frozen intent for one admitted history demand. Source, both history
/// revisions, the published and local JumpLatest epochs, the dispatch
/// generation and the cache revision fence every demand; a downward reading
/// reversal fences automatic demand while continued upward motion keeps the
/// same revision.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DemandFence {
    pub jump_epoch: u64,
    pub local_jump_epoch: u64,
    pub request: u64,
    pub cache_revision: u64,
    /// Opening incarnation the status was published under. A reopen of the
    /// same cache makes an admitted demand stale even when its rows survive.
    pub reader_revision: Option<u64>,
    pub direction_revision: u64,
}

/// What one refused admission belongs to: this dispatch generation, cache
/// revision and both JumpLatest epochs. The retry surface is only current while
/// all of them still match, so a later page, connection or user jump dismisses
/// it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FailureScope {
    pub request: u64,
    pub cache_revision: u64,
    pub reader_revision: Option<u64>,
    pub jump_epoch: u64,
    pub local_jump_epoch: u64,
}

/// A refused automatic demand stays refused for its scope: retrying it on every
/// wheel tick would just refill the mailbox. The reader's explicit retry is not
/// an automatic demand and always passes.
pub(super) fn locally_failed(
    stored: Option<FailureScope>,
    current: FailureScope,
    explicit_retry: bool,
) -> bool {
    !explicit_retry && stored == Some(current)
}

/// Exactly one admission retry is kept for a full mailbox: the wait is short
/// and the reader is at the edge, so one fresh resend is worth it. Every other
/// refusal, and a second full mailbox, is final for this demand.
pub(super) fn may_retry_admission(attempts: u32, code: octarium_api::ErrorCode) -> bool {
    attempts == 0 && code == octarium_api::ErrorCode::QueueFull
}

/// Whether a demand admitted before its measurement is still what the reader
/// wants. Source identity, both history revisions, both JumpLatest epochs and
/// the dispatch generation fence every demand. Paging eligibility and the
/// near-edge position are re-read because a page, failure or exhaustion may
/// have arrived meanwhile. Explicit retry bypasses only the directional, edge
/// and local failure checks, never the fences.
pub(super) fn demand_accepted(
    admitted: DemandFence,
    current: DemandFence,
    same_source: bool,
    explicit_retry: bool,
    at_start: bool,
    has_earlier: bool,
    load: Option<HistoryLoad>,
) -> bool {
    same_source
        && admitted.jump_epoch == current.jump_epoch
        && admitted.local_jump_epoch == current.local_jump_epoch
        && admitted.request == current.request
        && admitted.cache_revision == current.cache_revision
        && admitted.reader_revision == current.reader_revision
        && can_request(has_earlier, load, explicit_retry)
        && (explicit_retry
            || (at_start && admitted.direction_revision == current.direction_revision))
}

/// One admitted demand per source may be measuring. Dropping the guard is the
/// only clear path, so a cancelled or failed attempt cannot keep the next
/// demand out.
pub(super) struct MeasurementGuard {
    measuring: std::rc::Rc<std::cell::Cell<bool>>,
}

impl MeasurementGuard {
    pub(super) fn acquire(measuring: std::rc::Rc<std::cell::Cell<bool>>) -> Option<Self> {
        if measuring.replace(true) {
            None
        } else {
            Some(Self { measuring })
        }
    }
}

impl Drop for MeasurementGuard {
    fn drop(&mut self) {
        self.measuring.set(false);
    }
}

/// Start before the reader reaches the hard edge, without treating size-only
/// callbacks (including a completed prepend) as another request.
pub(super) fn should_prefetch(
    stable_geometry: bool,
    previous_y: f32,
    y: f32,
    viewport_height: f32,
    has_earlier: bool,
    load: Option<HistoryLoad>,
) -> bool {
    stable_geometry
        && y < previous_y
        && y <= (viewport_height * 0.75).max(space::LG * 4.0)
        && has_earlier
        && !load.is_some_and(|load| load.is_loading() || matches!(load, HistoryLoad::Failed(_)))
}

pub(super) fn near_newer_edge(remaining: f32, viewport_height: f32) -> bool {
    remaining <= (viewport_height * 0.75).max(space::LG * 4.0)
}

#[cfg(test)]
mod tests;
