//! Unified scroll controller for one retained transcript stream.
//!
//! NSH owns the physical scroll view and its row measurement anchoring. This
//! controller owns the reader's single-stream policy: follow intent feedback,
//! explicit user gestures, programmatic scroll fencing, tail pinning, reading
//! anchors across row/window splices, disclosure hold/reveal compensation, and
//! the reader-side message-window demand latch. The backend paging window
//! (`controller/history.rs`) remains the page authority; this module only
//! decides when the reader wants a page and how its arrival must preserve the
//! viewport.
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::prelude::{Point, Points};
use octarium_ui_kit::style::space;

use super::{
    HistoryLoad,
    paging::{self, EdgeAnchor, FailureScope, PageDirection, Prepend, ScrollGeometry, UpwardBurst},
};

const USER_INPUT_GRACE: Duration = Duration::from_millis(250);
const COASTING_STEP_GRACE: Duration = Duration::from_millis(120);
const COASTING_IDLE_TIMEOUT: Duration = Duration::from_millis(150);
const DISCLOSURE_HOLD: Duration = Duration::from_millis(300);
const TAIL_REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_ANCHOR_PASSES: u8 = 2;
const MAX_UNDERFLOW_PAGES: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ScrollCommand {
    ToEnd,
    ToIndex { index: usize, intra: f32 },
}

/// Everything the controller needs from the view for one decision. Values are
/// snapshots read untracked at the event boundary; the controller owns no
/// signals and can be tested without an NSH runtime.
#[derive(Clone, Copy)]
pub(super) struct ScrollEnv {
    pub now: Instant,
    pub active: bool,
    pub following: bool,
    pub detached: bool,
    pub has_earlier: bool,
    pub has_newer: bool,
    pub load: Option<HistoryLoad>,
    pub cache_revision: Option<u64>,
}

#[derive(Default)]
pub(super) struct ScrollOutcome {
    pub commands: Vec<ScrollCommand>,
    pub follow: Option<bool>,
    pub invalidate_navigation: bool,
    pub earlier_demand: bool,
    pub newer_demand: bool,
    pub report_viewport: bool,
}

#[derive(Default)]
pub(super) struct WheelOutcome {
    pub follow: Option<bool>,
    pub invalidate_navigation: bool,
    pub earlier_prefetch: bool,
}

#[derive(Default)]
pub(super) struct KeyOutcome {
    pub follow: Option<bool>,
    pub invalidate_navigation: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum TailScroll {
    #[default]
    Idle,
    Requested,
    Settling {
        since: Instant,
        retries: u8,
    },
}

impl TailScroll {
    fn request(self) -> Self {
        match self {
            Self::Settling { .. } => self,
            _ => Self::Requested,
        }
    }

    /// Returns the next state, whether this report belongs to the automatic
    /// scroll, and whether to retry at the measured end.
    pub(super) fn report(
        self,
        now: Instant,
        remaining: f32,
        delta_y: f32,
        extent_changed_at_end: bool,
        has_user_input: bool,
    ) -> (Self, bool, bool) {
        if has_user_input {
            return (Self::Idle, false, false);
        }
        if let Self::Settling { since, retries } = self {
            if now.saturating_duration_since(since) >= Duration::from_millis(250) {
                return (Self::Idle, false, false);
            }
            if remaining.abs() <= space::XS {
                return (Self::Idle, true, false);
            }
            let retry = remaining > space::XS && retries < 4;
            return (
                Self::Settling {
                    since,
                    retries: retries.saturating_add(u8::from(retry)),
                },
                true,
                retry,
            );
        }
        let requested = matches!(self, Self::Requested);
        let past_end =
            delta_y >= 0.0 && remaining < -space::XS && (requested || extent_changed_at_end);
        let moving_to_end =
            delta_y > 0.0 && remaining > space::XS && (requested || extent_changed_at_end);
        if past_end || moving_to_end {
            return (
                Self::Settling {
                    since: now,
                    retries: 0,
                },
                true,
                false,
            );
        }
        if requested && delta_y < 0.0 && remaining > space::XS {
            return (
                Self::Settling {
                    since: now,
                    retries: 1,
                },
                true,
                true,
            );
        }
        if requested && remaining.abs() <= space::XS {
            return (Self::Idle, true, false);
        }
        (self, false, false)
    }
}

#[derive(Clone, Default)]
struct ScrollPhase {
    coasting: bool,
    gesture_end_offset: Option<f32>,
    dragging: bool,
    gesture: u64,
    last_user_input_at: Option<Instant>,
    last_scroll_move_at: Option<Instant>,
}

impl ScrollPhase {
    fn drag_start(&mut self, now: Instant) {
        self.gesture = self.gesture.wrapping_add(1);
        self.dragging = true;
        self.coasting = false;
        self.last_user_input_at = Some(now);
        self.last_scroll_move_at = Some(now);
    }

    fn drag_end(&mut self, now: Instant) {
        self.dragging = false;
        self.coasting = true;
        self.last_user_input_at = Some(now);
        self.last_scroll_move_at = Some(now);
    }

    fn mark_user_input(&mut self, now: Instant) {
        self.last_user_input_at = Some(now);
        self.last_scroll_move_at = Some(now);
    }

    fn on_scroll_tick(&mut self, now: Instant) {
        if self.coasting {
            let keep = self
                .last_scroll_move_at
                .is_some_and(|at| now.saturating_duration_since(at) <= COASTING_IDLE_TIMEOUT);
            if keep {
                if self
                    .last_scroll_move_at
                    .is_some_and(|at| now.saturating_duration_since(at) <= COASTING_STEP_GRACE)
                {
                    self.last_user_input_at = Some(now);
                }
                self.last_scroll_move_at = Some(now);
            } else {
                self.coasting = false;
            }
        }
    }

    fn has_recent_user_input(&self, now: Instant) -> bool {
        self.dragging
            || self.coasting
            || self
                .last_user_input_at
                .is_some_and(|at| now.saturating_duration_since(at) <= USER_INPUT_GRACE)
    }

    fn interrupted(&mut self) {
        self.gesture_end_offset = None;
        self.dragging = false;
        self.coasting = false;
    }
}

struct WindowState {
    projected_revision: u64,
    earlier_demand_admitted: bool,
    spliced_underneath: bool,
    direction_revision: u64,
    downward_direction: u64,
    earlier_burst: UpwardBurst,
    downward_burst: UpwardBurst,
    underflow_pages: u8,
    measuring: Rc<Cell<bool>>,
    local_failure: Option<FailureScope>,
    pending_page: Option<Prepend>,
    page_id: u64,
}

impl WindowState {
    fn new(initial_revision: u64) -> Self {
        Self {
            projected_revision: initial_revision,
            earlier_demand_admitted: false,
            spliced_underneath: false,
            direction_revision: 0,
            downward_direction: 0,
            earlier_burst: UpwardBurst::default(),
            downward_burst: UpwardBurst::default(),
            underflow_pages: 0,
            measuring: Rc::new(Cell::new(false)),
            local_failure: None,
            pending_page: None,
            page_id: 0,
        }
    }
}

pub(super) struct ScrollController {
    phase: ScrollPhase,
    tail: TailScroll,
    tail_requested_at: Option<Instant>,
    geometry: Option<ScrollGeometry>,
    offset: Point<Points>,
    at_start: bool,
    at_newer_edge: bool,
    at_latest: bool,
    programmatic: Rc<Cell<u32>>,
    disclosure_hold: u64,
    disclosure_hold_until: Option<Instant>,
    disclosure_target: f32,
    anchor: Option<EdgeAnchor>,
    anchor_attempts: u8,
    anchor_settling: bool,
    anchor_settling_since: Option<Instant>,
    window: WindowState,
}

impl ScrollController {
    pub(super) fn new(initial_cache_revision: u64) -> Self {
        Self {
            phase: ScrollPhase::default(),
            tail: TailScroll::Idle,
            tail_requested_at: None,
            geometry: None,
            offset: Point::default(),
            at_start: true,
            at_newer_edge: false,
            at_latest: true,
            programmatic: Rc::new(Cell::new(0)),
            disclosure_hold: 0,
            disclosure_hold_until: None,
            disclosure_target: f32::NAN,
            anchor: None,
            anchor_attempts: 0,
            anchor_settling: false,
            anchor_settling_since: None,
            window: WindowState::new(initial_cache_revision),
        }
    }

    pub(super) fn enter_programmatic(&self) -> ScrollRestoreGuard {
        self.programmatic
            .set(self.programmatic.get().saturating_add(1));
        ScrollRestoreGuard(self.programmatic.clone())
    }

    pub(super) fn geometry(&self) -> Option<ScrollGeometry> {
        self.geometry
    }

    pub(super) fn offset(&self) -> Point<Points> {
        self.offset
    }

    pub(super) fn at_start(&self) -> bool {
        self.at_start
    }

    pub(super) fn at_latest(&self) -> bool {
        self.at_latest
    }

    pub(super) fn gesture(&self) -> u64 {
        self.phase.gesture
    }

    pub(super) fn is_coasting(&self) -> bool {
        self.phase.coasting
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.phase.dragging
    }

    pub(super) fn pending_page(&self) -> Option<Prepend> {
        self.window.pending_page
    }

    pub(super) fn pending_page_present(&self) -> bool {
        self.window.pending_page.is_some()
    }

    pub(super) fn set_pending_page(&mut self, page: Prepend) {
        if page.direction == PageDirection::Earlier {
            self.window.earlier_demand_admitted = true;
        }
        self.window.pending_page = Some(page);
    }

    pub(super) fn clear_pending_page(&mut self) {
        self.window.pending_page = None;
    }

    pub(super) fn next_page_id(&mut self) -> u64 {
        self.window.page_id = self.window.page_id.wrapping_add(1);
        self.window.page_id
    }

    pub(super) fn spliced_underneath(&self) -> bool {
        self.window.spliced_underneath
    }

    pub(super) fn direction_revision(&self) -> u64 {
        self.window.direction_revision
    }

    pub(super) fn observe_earlier_burst(&mut self, now: Instant) {
        self.window.earlier_burst.observe(now);
        if self.window.pending_page.is_some() {
            self.window.earlier_burst.consume_current();
        }
    }

    pub(super) fn observe_downward_burst(&mut self, now: Instant) {
        self.window.downward_burst.observe(now);
        if self.window.pending_page.is_some() {
            self.window.downward_burst.consume_current();
        }
    }

    pub(super) fn earlier_burst_available(&self) -> bool {
        self.window.earlier_burst.available()
    }

    pub(super) fn downward_burst_available(&self) -> bool {
        self.window.downward_burst.available()
    }

    pub(super) fn consume_earlier_burst(&mut self) {
        self.window.earlier_burst.consume_current();
    }

    pub(super) fn consume_downward_burst(&mut self) {
        self.window.downward_burst.consume_current();
    }

    pub(super) fn leave_earlier_edge(&mut self) {
        self.window.earlier_burst.leave_edge();
    }

    pub(super) fn leave_downward_edge(&mut self) {
        self.window.downward_burst.leave_edge();
    }

    pub(super) fn reverse_earlier_burst(&mut self) {
        self.window.earlier_burst.reverse();
    }

    pub(super) fn reverse_downward_burst(&mut self) {
        self.window.downward_burst.reverse();
    }

    pub(super) fn begin_measurement(&self) -> Option<paging::MeasurementGuard> {
        paging::MeasurementGuard::acquire(self.window.measuring.clone())
    }

    pub(super) fn note_underflow_fill(&mut self) {
        self.window.underflow_pages = self.window.underflow_pages.saturating_add(1);
    }

    pub(super) fn underflow_exhausted(&self) -> bool {
        self.window.underflow_pages >= MAX_UNDERFLOW_PAGES
    }

    pub(super) fn local_failure(&self) -> Option<FailureScope> {
        self.window.local_failure
    }

    pub(super) fn set_local_failure(&mut self, scope: FailureScope) {
        self.window.local_failure = Some(scope);
    }

    pub(super) fn clear_local_failure(&mut self) {
        self.window.local_failure = None;
    }

    pub(super) fn locally_failed(&self, scope: FailureScope, explicit_retry: bool) -> bool {
        paging::locally_failed(self.window.local_failure, scope, explicit_retry)
    }

    pub(super) fn user_input(&mut self, now: Instant) {
        self.phase.mark_user_input(now);
        self.cancel_tail();
    }

    pub(super) fn cancel_tail(&mut self) {
        self.tail = TailScroll::Idle;
        self.tail_requested_at = None;
    }

    fn clear_tail_if_idle(&mut self) {
        if matches!(self.tail, TailScroll::Idle) {
            self.tail_requested_at = None;
        }
    }

    pub(super) fn drag_start(&mut self, now: Instant) {
        self.phase.drag_start(now);
        self.phase.gesture_end_offset = self
            .geometry
            .map(|size| (size.content.height.0 - size.viewport.height.0).max(0.0));
        self.cancel_tail();
        self.clear_disclosure_hold();
        self.reset_anchor_attempts();
    }

    pub(super) fn drag_end(&mut self, now: Instant) {
        self.phase.drag_end(now);
    }

    pub(super) fn momentum_start(&mut self, now: Instant) {
        self.phase.mark_user_input(now);
        self.phase.coasting = true;
    }

    pub(super) fn momentum_end(&mut self, now: Instant) {
        self.phase.interrupted();
        self.phase.mark_user_input(now);
        if !self.at_start {
            self.leave_earlier_edge();
        }
        if !self.at_newer_edge {
            self.leave_downward_edge();
        }
    }

    pub(super) fn scroll_end(&mut self, env: &ScrollEnv) -> Option<ScrollCommand> {
        self.phase.interrupted();
        self.phase.mark_user_input(env.now);
        self.reset_anchor_attempts();
        if !self.at_start {
            self.leave_earlier_edge();
        }
        if !self.at_newer_edge {
            self.leave_downward_edge();
        }
        // A native bounce or momentum end can leave a following reader short
        // of the tail after the extent grew. Resume the tail now that the
        // gesture guards are clear; an explicit upward move already paused
        // follow, so this cannot fight a reader who meant to leave the end.
        if env.active && env.following && !env.detached && self.remaining() > space::XS {
            self.request_tail(env, false)
        } else {
            None
        }
    }

    pub(super) fn begin_disclosure_open(&mut self, now: Instant) -> u64 {
        let generation = self.disclosure_hold.wrapping_add(1).max(1);
        self.disclosure_hold = generation;
        self.disclosure_hold_until = Some(now + DISCLOSURE_HOLD);
        generation
    }

    pub(super) fn expire_disclosure_hold(&mut self, generation: u64, now: Instant) {
        if self.disclosure_hold == generation {
            let expired = self.disclosure_hold_until.is_none_or(|until| now >= until);
            if expired {
                self.disclosure_hold = 0;
                self.disclosure_hold_until = None;
            }
        }
    }

    pub(super) fn disclosure_held(&self, now: Instant) -> bool {
        self.disclosure_hold != 0 && self.disclosure_hold_until.is_none_or(|until| now < until)
    }

    pub(super) fn clear_disclosure_hold(&mut self) {
        self.disclosure_hold = 0;
        self.disclosure_hold_until = None;
    }

    pub(super) fn reveal_scroll_target(&mut self, actual: f32, delta: f32) -> f32 {
        let target = disclosure_scroll_target(actual, self.disclosure_target, delta);
        self.disclosure_target = target;
        target
    }

    pub(super) fn observe_anchor(&mut self, anchor: Option<EdgeAnchor>, now: Instant) {
        self.expire_anchor_settling(now);
        if self.anchor_settling {
            return;
        }
        self.anchor = anchor;
        self.anchor_attempts = 0;
    }

    fn expire_anchor_settling(&mut self, now: Instant) {
        if self.anchor_settling
            && self.anchor_settling_since.is_some_and(|since| {
                now.saturating_duration_since(since) >= Duration::from_millis(350)
            })
        {
            self.anchor_settling = false;
            self.anchor_attempts = 0;
            self.anchor_settling_since = None;
        }
    }

    pub(super) fn anchor_command_issued(&mut self, now: Instant) {
        self.anchor_settling = true;
        self.anchor_attempts = self.anchor_attempts.max(1);
        self.anchor_settling_since = Some(now);
    }

    pub(super) fn anchor(&self) -> Option<EdgeAnchor> {
        self.anchor
    }

    /// Establish the reading position a paused reader must keep across a row
    /// or message-window splice.
    pub(super) fn hold_anchor(&mut self, anchor: EdgeAnchor) {
        self.anchor = Some(anchor);
        self.anchor_attempts = 0;
        self.anchor_settling = false;
        self.anchor_settling_since = None;
    }

    pub(super) fn reset_anchor_attempts(&mut self) {
        self.anchor_attempts = 0;
        self.anchor_settling = false;
        self.anchor_settling_since = None;
    }

    fn clear_anchor_on_user_move(&mut self) {
        self.anchor = None;
        self.reset_anchor_attempts();
    }

    /// Decide whether a measured paused position needs one bounded correction
    /// to return to the stored reading anchor.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn anchor_correction(
        &mut self,
        now: Instant,
        active: bool,
        following: bool,
        may_correct: bool,
        target_index: usize,
        target_intra: f32,
        measured_index: usize,
        measured_intra: f32,
    ) -> Option<ScrollCommand> {
        self.expire_anchor_settling(now);
        if !active || following || !may_correct {
            return None;
        }
        if measured_index == target_index && (measured_intra - target_intra).abs() <= 1.0 {
            self.reset_anchor_attempts();
            return None;
        }
        if self.anchor_attempts >= MAX_ANCHOR_PASSES {
            self.reset_anchor_attempts();
            return None;
        }
        self.anchor_attempts = self.anchor_attempts.saturating_add(1);
        self.anchor_settling = true;
        self.anchor_settling_since = Some(now);
        Some(ScrollCommand::ToIndex {
            index: target_index,
            intra: target_intra,
        })
    }

    pub(super) fn request_anchor_command(
        &mut self,
        target: EdgeAnchor,
        resolved_index: usize,
        now: Instant,
    ) -> ScrollCommand {
        self.hold_anchor(target);
        self.anchor_settling = true;
        self.anchor_settling_since = Some(now);
        ScrollCommand::ToIndex {
            index: resolved_index,
            intra: target.intra,
        }
    }

    fn can_tail(&self, env: &ScrollEnv, now: Instant) -> bool {
        env.active
            && env.following
            && !env.detached
            && self.window.pending_page.is_none()
            && !self.disclosure_held(now)
            && self.programmatic.get() == 0
            && !self.phase.dragging
            && !self.phase.coasting
    }

    pub(super) fn request_tail(&mut self, env: &ScrollEnv, force: bool) -> Option<ScrollCommand> {
        if !env.active || !env.following || env.detached {
            return None;
        }
        if force {
            // Explicit navigation (jump/send/End/restore) takes precedence over
            // an in-flight restore pin, momentum or disclosure reveal hold.
            self.phase.coasting = false;
            self.phase.dragging = false;
            self.clear_disclosure_hold();
        } else {
            if !self.can_tail(env, env.now) {
                return None;
            }
            if !matches!(self.tail, TailScroll::Idle) {
                return None;
            }
        }
        if self
            .tail_requested_at
            .is_some_and(|at| env.now.saturating_duration_since(at) > TAIL_REQUEST_TIMEOUT)
        {
            self.tail = TailScroll::Idle;
        }
        self.tail = if force {
            TailScroll::Requested
        } else {
            self.tail.request()
        };
        self.tail_requested_at = Some(env.now);
        Some(ScrollCommand::ToEnd)
    }

    pub(super) fn request_disclosure_tail(&mut self, env: &ScrollEnv) -> Option<ScrollCommand> {
        if !self.can_tail(env, env.now)
            || self
                .phase
                .last_user_input_at
                .is_some_and(|at| env.now.saturating_duration_since(at) <= USER_INPUT_GRACE)
        {
            return None;
        }
        self.tail = self.tail.request();
        self.tail_requested_at = Some(env.now);
        Some(ScrollCommand::ToEnd)
    }

    pub(super) fn request_latest(&mut self, env: &ScrollEnv) -> Option<ScrollCommand> {
        self.clear_anchor();
        self.request_tail(env, true)
    }

    pub(super) fn clear_anchor(&mut self) {
        self.anchor = None;
        self.reset_anchor_attempts();
    }

    pub(super) fn on_rows_mutated(
        &mut self,
        env: &ScrollEnv,
        mutated: bool,
    ) -> Option<ScrollCommand> {
        if !mutated {
            return None;
        }
        self.request_tail(env, false)
    }

    pub(super) fn on_layout(&mut self, env: &ScrollEnv) -> Option<ScrollCommand> {
        if !self.can_tail(env, env.now) {
            return None;
        }
        if self
            .tail_requested_at
            .is_some_and(|at| env.now.saturating_duration_since(at) > TAIL_REQUEST_TIMEOUT)
        {
            self.tail = TailScroll::Idle;
            self.tail_requested_at = None;
        }
        let remaining = self.remaining();
        if remaining <= space::XS {
            self.tail = TailScroll::Idle;
            self.clear_tail_if_idle();
            return None;
        }
        self.request_tail(env, false)
    }

    fn remaining(&self) -> f32 {
        self.geometry.map_or(0.0, |geometry| {
            (geometry.content.height.0 - geometry.viewport.height.0).max(0.0) - self.offset.y.0
        })
    }

    pub(super) fn on_wheel(
        &mut self,
        env: &ScrollEnv,
        delta: f32,
        restored: bool,
        handoff: bool,
    ) -> WheelOutcome {
        let mut outcome = WheelOutcome::default();
        if !env.active {
            return outcome;
        }
        if delta != 0.0 {
            self.user_input(env.now);
        }
        if delta > 0.0 {
            self.window.spliced_underneath = false;
            outcome.invalidate_navigation = true;
            self.window.direction_revision = self.window.direction_revision.wrapping_add(1);
            self.reverse_earlier_burst();
            self.observe_downward_burst(env.now);
        } else if delta < 0.0 {
            if handoff || !restored {
                outcome.invalidate_navigation = true;
            }
            self.window.downward_direction = self.window.downward_direction.wrapping_add(1);
            self.reverse_downward_burst();
            let can_move_up = self.offset.y.0 > space::XS;
            if can_move_up && env.following {
                outcome.follow = Some(false);
            }
            self.observe_earlier_burst(env.now);
            if self.at_start && !env.following {
                outcome.earlier_prefetch = true;
            }
        }
        outcome
    }

    pub(super) fn on_key_up(&mut self, env: &ScrollEnv) -> KeyOutcome {
        let mut outcome = KeyOutcome::default();
        if !env.active {
            return outcome;
        }
        self.user_input(env.now);
        outcome.invalidate_navigation = true;
        if self.offset.y.0 > space::XS && env.following {
            outcome.follow = Some(false);
        }
        outcome
    }

    pub(super) fn on_key_end(&mut self, env: &ScrollEnv) -> (KeyOutcome, Option<ScrollCommand>) {
        let mut outcome = KeyOutcome::default();
        if !env.active {
            return (outcome, None);
        }
        self.user_input(env.now);
        if !env.detached {
            if !env.following {
                outcome.follow = Some(true);
            }
            let mut following_env = *env;
            following_env.following = true;
            let command = self.request_tail(&following_env, true);
            return (outcome, command);
        }
        (outcome, None)
    }

    pub(super) fn on_key_down(&mut self, env: &ScrollEnv) {
        if env.active {
            self.user_input(env.now);
        }
    }

    pub(super) fn on_scroll(
        &mut self,
        env: &ScrollEnv,
        offset: Point<Points>,
        geometry: ScrollGeometry,
    ) -> ScrollOutcome {
        let mut outcome = ScrollOutcome::default();
        self.phase.on_scroll_tick(env.now);
        self.expire_anchor_settling(env.now);
        let previous_geometry = self.geometry;
        let same_geometry = previous_geometry == Some(geometry);
        self.geometry = Some(geometry);
        let old_offset = self.offset;
        self.offset = offset;
        if !env.active {
            if geometry.viewport.height.0 > 0.0 {
                self.at_start =
                    offset.y.0 <= (geometry.viewport.height.0 * 0.75).max(space::LG * 4.0);
            }
            return outcome;
        }
        let remaining = geometry.content.height.0 - geometry.viewport.height.0 - offset.y.0;
        let pending_page = self.window.pending_page;
        let can_follow = env.following
            && pending_page.is_none()
            && !self.disclosure_held(env.now)
            && self.programmatic.get() == 0;
        let explicit_user_input = self.phase.has_recent_user_input(env.now);
        let tail_was_active = !matches!(self.tail, TailScroll::Idle);
        let delta_y = offset.y.0 - old_offset.y.0;
        let content_delta = previous_geometry.map_or(0.0, |previous| {
            geometry.content.height.0 - previous.content.height.0
        });
        // Touch offsets can first arrive after release. Only treat motion
        // back toward the original end as a rebound. Crossing that edge
        // into older messages is a swipe, even while coasting.
        let platform_rebound = self.phase.coasting
            && !self.phase.dragging
            && delta_y < 0.0
            && env.following
            && self
                .phase
                .gesture_end_offset
                .is_some_and(|end| old_offset.y.0 > end && offset.y.0 >= end - space::XS);
        let now_at_start = offset.y.0 <= (geometry.viewport.height.0 * 0.75).max(space::LG * 4.0);
        // A revision this reader did not ask for replaced rows under it: the
        // following offset report is NSH re-pinning them, not the reader moving
        // into history. Classify it before deciding whether this report is a
        // genuine user move.
        let projected = self.window.projected_revision;
        let cache_revision_now = env.cache_revision.unwrap_or(projected);
        let revision_changed = cache_revision_now != projected;
        self.window.projected_revision = cache_revision_now;
        let ours = self.window.earlier_demand_admitted;
        if revision_changed {
            self.window.earlier_demand_admitted = false;
        }
        let replaced_externally = revision_changed && !ours;
        if replaced_externally {
            self.window.spliced_underneath = true;
        } else if offset.y.0 > old_offset.y.0 || !now_at_start {
            self.window.spliced_underneath = false;
        }
        let (mut tail, auto_tail_report, retry_tail) = if can_follow
            && tail_was_active
            && same_geometry
            && old_offset == offset
            && remaining > space::XS
            && !explicit_user_input
        {
            // An identical callback is neither a landing nor a new measurement.
            // Keep the outstanding command without spending a retry.
            (self.tail, true, false)
        } else if can_follow {
            let end = (geometry.content.height.0 - geometry.viewport.height.0).max(0.0);
            let extent_changed_at_end = previous_geometry.is_some_and(|previous| {
                let previous_end =
                    (previous.content.height.0 - previous.viewport.height.0).max(0.0);
                previous_end != end && (previous_end - old_offset.y.0).abs() <= space::XS
            });
            self.tail.report(
                env.now,
                end - offset.y.0,
                delta_y,
                extent_changed_at_end,
                explicit_user_input,
            )
        } else {
            (TailScroll::Idle, false, false)
        };
        // A negative offset delta without shrinking content is a reader move,
        // not a stale tail target or a shrink clamp. Never let an outstanding
        // auto-tail request swallow real upward input.
        let tail_auto =
            auto_tail_report && !(delta_y < 0.0 && content_delta >= -0.5 && !platform_rebound);
        if !tail_auto {
            tail = TailScroll::Idle;
        }
        let retry_tail = retry_tail && tail_auto;
        self.tail = tail;
        self.clear_tail_if_idle();
        // Continue the same measured landing. A forced request would restart
        // Settling at retry zero and override the active gesture guards.
        if retry_tail && self.can_tail(env, env.now) {
            outcome.commands.push(ScrollCommand::ToEnd);
        }
        let before_splice = pending_page
            .zip(env.cache_revision)
            .is_some_and(|(page, revision)| page.fence.cache_revision == revision);
        let geometric_user_move =
            paging::is_user_scroll_move(previous_geometry, geometry, old_offset.y.0, offset.y.0)
                && !tail_auto
                && !platform_rebound
                && (pending_page.is_none() || before_splice)
                && self.programmatic.get() == 0;
        let pending_command = self.anchor_settling
            || (tail_was_active && !tail_auto && !matches!(self.tail, TailScroll::Idle));
        let programmatic_splice = self.window.spliced_underneath && !explicit_user_input;
        let user_moved = geometric_user_move
            && (explicit_user_input
                || (!pending_command && !programmatic_splice && !self.disclosure_held(env.now)));
        if user_moved {
            outcome.invalidate_navigation = true;
            self.clear_anchor_on_user_move();
            self.reset_anchor_attempts();
        }
        if user_moved && paging::is_downward_reversal(old_offset.y.0, offset.y.0) {
            self.window.direction_revision = self.window.direction_revision.wrapping_add(1);
            self.reverse_earlier_burst();
            self.observe_downward_burst(env.now);
        }
        let was_at_start = self.at_start;
        self.at_start = now_at_start;
        if user_moved && was_at_start && !now_at_start {
            self.leave_earlier_edge();
        }
        if user_moved && offset.y.0 < old_offset.y.0 {
            self.window.downward_direction = self.window.downward_direction.wrapping_add(1);
            self.reverse_downward_burst();
            self.observe_earlier_burst(env.now);
        }
        if user_moved
            && !self.window.spliced_underneath
            && paging::should_prefetch(
                true,
                old_offset.y.0,
                offset.y.0,
                geometry.viewport.height.0,
                env.has_earlier,
                env.load,
            )
        {
            outcome.earlier_demand = true;
        }
        let near_newer = paging::near_newer_edge(remaining, geometry.viewport.height.0);
        let was_near_newer = self.at_newer_edge;
        self.at_newer_edge = near_newer;
        if user_moved && was_near_newer && !near_newer {
            self.leave_downward_edge();
        }
        if user_moved
            && near_newer
            && env.has_newer
            && self.programmatic.get() == 0
            && self.window.pending_page.is_none()
        {
            outcome.newer_demand = true;
        }
        if self.programmatic.get() == 0 {
            self.at_latest = remaining <= space::XS;
        }
        if self.disclosure_held(env.now) {
            if user_moved {
                self.clear_disclosure_hold();
            } else if remaining > space::XS && env.following {
                outcome.follow = Some(false);
            }
        } else if !tail_auto
            && !same_geometry
            && remaining > space::XS
            && can_follow
            && !user_moved
            && !explicit_user_input
            && let Some(command) = self.request_tail(env, false)
        {
            outcome.commands.push(command);
        }
        if old_offset != offset {
            let was_following = env.following;
            if user_moved {
                // Use the same end tolerance as layout and scroll_end. A wider
                // follow region would pull a reader back after a small move.
                let following = if offset.y.0 < old_offset.y.0
                    && should_pause_follow_on_upward_move(user_moved, self.programmatic.get())
                {
                    was_following && self.at_latest
                } else {
                    was_following || (!env.detached && self.at_latest)
                };
                if following != was_following {
                    outcome.follow = Some(following);
                }
            }
            outcome.report_viewport = true;
        }
        outcome
    }

    /// Decide whether a page arrival needs one anchor correction. The view
    /// resolves the stored row against the new rows and measures the landing
    /// position; the controller owns the policy.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn page_anchor_command(
        &mut self,
        direction: PageDirection,
        following: bool,
        at_top: bool,
        target_index: usize,
        target_intra: f32,
        replaced_id: bool,
        measured: Option<(usize, f32)>,
        may_correct: bool,
    ) -> Option<ScrollCommand> {
        if following || !may_correct {
            return None;
        }
        let (measured_index, measured_intra) = measured?;
        match direction {
            PageDirection::Earlier => {
                let mismatch = if at_top {
                    measured_index != target_index || (measured_intra - target_intra).abs() > 1.0
                } else {
                    measured_index != target_index
                };
                mismatch.then_some(ScrollCommand::ToIndex {
                    index: target_index,
                    intra: target_intra,
                })
            }
            PageDirection::Newer => (replaced_id && measured_index.abs_diff(target_index) > 1)
                .then_some(ScrollCommand::ToIndex {
                    index: target_index,
                    intra: target_intra,
                }),
        }
    }

    pub(super) fn settle_after_page(&mut self, coasting: bool) {
        if !coasting && !self.at_start {
            self.leave_earlier_edge();
        }
        if !coasting && !self.at_newer_edge {
            self.leave_downward_edge();
        }
        self.clear_pending_page();
        // A page splice is a completed window change: allow a fresh anchor
        // measurement to seed the next one.
        self.reset_anchor_attempts();
    }
}

pub(super) struct ScrollRestoreGuard(Rc<Cell<u32>>);

impl Drop for ScrollRestoreGuard {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

/// Upward offset changes that survived layout-compensation and programmatic
/// filtering are genuine reader movement; pause follow immediately. Layout
/// re-measurement and explicit tail/anchor commands are excluded before this
/// decision, not by geometry timestamps.
pub(super) fn should_pause_follow_on_upward_move(
    user_moved: bool,
    programmatic_depth: u32,
) -> bool {
    user_moved && programmatic_depth == 0
}

/// One upward-reveal step: follow a pending target while layout frames outrun
/// the Scroll callback, but yield to a real user move outside that window.
pub(super) fn disclosure_scroll_target(actual: f32, pending: f32, delta: f32) -> f32 {
    let base = if pending.is_finite() && actual <= pending + 2.0 && pending - actual <= 48.0 {
        pending
    } else {
        actual
    };
    // The platform clamps to the live content range; keeping the requested
    // target lets a later, taller layout catch up instead of losing growth.
    (base + delta).max(0.0)
}

#[cfg(test)]
mod tests {
    use nsh_core::prelude::*;
    use octarium_domain::session::message::MessageRole;
    use octarium_ui_message::rows::RowId;

    use super::*;

    fn row_ids() -> (RowId, RowId) {
        let rows = crate::test_transcript::projected_with_roles(
            1,
            [MessageRole::User, MessageRole::Assistant],
        );
        (rows[0].id, rows[1].id)
    }

    fn anchor(row: RowId, intra: f32) -> EdgeAnchor {
        EdgeAnchor {
            row,
            source: None,
            next_row: None,
            intra,
            scroll_y: 0.0,
        }
    }

    fn geometry(content: f32, viewport: f32) -> ScrollGeometry {
        ScrollGeometry {
            content: nsh_core::Size::new(px(800.0), px(content)),
            viewport: nsh_core::Size::new(px(800.0), px(viewport)),
            zoom_scale: 1.0,
        }
    }

    fn offset(y: f32) -> Point<Points> {
        Point::new(Points(0.0), Points(y))
    }

    fn env_at(now: Instant, following: bool) -> ScrollEnv {
        ScrollEnv {
            now,
            active: true,
            following,
            detached: false,
            has_earlier: true,
            has_newer: true,
            load: Some(HistoryLoad::Idle),
            cache_revision: Some(0),
        }
    }

    #[test]
    fn follow_requests_one_tail_pin_per_extent_growth_until_landing() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        // First observation at the tail records geometry.
        let outcome = controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        assert!(outcome.commands.is_empty());
        assert!(controller.at_latest());

        // Stream growth asks once for a tail pin.
        let command = controller.on_rows_mutated(&env, true);
        assert!(matches!(command, Some(ScrollCommand::ToEnd)));
        // While that request is pending, more mutations/layouts must not stack up
        // competing tail commands: NSH's pin retargets the same end.
        assert!(controller.on_rows_mutated(&env, true).is_none());
        assert!(controller.on_layout(&env).is_none());

        // The platform reports the new tail after the extent grew.
        let outcome = controller.on_scroll(&env, offset(700.0), geometry(1100.0, 400.0));
        assert!(outcome.commands.is_empty());
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);
        assert!(controller.at_latest());

        // A later growth after landing can request again.
        assert!(matches!(
            controller.on_rows_mutated(&env, true),
            Some(ScrollCommand::ToEnd)
        ));
    }

    #[test]
    fn unchanged_scroll_reports_do_not_reissue_a_pending_pin() {
        let env = env_at(Instant::now(), true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        let size = geometry(1040.0, 400.0);
        assert_eq!(
            controller
                .on_scroll(&env, offset(600.0), size)
                .commands
                .len(),
            1
        );
        for _ in 0..10 {
            assert!(
                controller
                    .on_scroll(&env, offset(600.0), size)
                    .commands
                    .is_empty()
            );
            assert!(controller.on_layout(&env).is_none());
        }
    }

    #[test]
    fn reading_just_above_the_end_stays_put_until_the_actual_end() {
        let now = Instant::now();
        let mut env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        let size = geometry(1000.0, 400.0);
        controller.on_scroll(&env, offset(600.0), size);
        let step = controller.on_scroll(&env, offset(588.0), size);
        assert!(step.commands.is_empty());
        assert_eq!(step.follow, Some(false));
        env.following = false;
        for y in [580.0, 588.0, 590.0, 588.0] {
            let step = controller.on_scroll(&env, offset(y), size);
            assert!(step.commands.is_empty());
            assert!(step.follow.is_none());
            assert!(controller.scroll_end(&env).is_none());
            assert!(controller.on_layout(&env).is_none());
        }
        let landed = controller.on_scroll(&env, offset(600.0), size);
        assert_eq!(landed.follow, Some(true));
        assert!(landed.commands.is_empty());
    }

    #[test]
    fn measured_tail_retries_keep_their_budget_across_command_dispatch() {
        let env = env_at(Instant::now(), true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        assert!(controller.on_rows_mutated(&env, true).is_some());
        for step in 1..=10 {
            let shrink = step as f32 * 8.0;
            let outcome = controller.on_scroll(
                &env,
                offset(560.0 - shrink),
                geometry(1000.0 - shrink, 400.0),
            );
            assert_eq!(outcome.commands.len(), usize::from(step <= 4));
            assert!(outcome.follow.is_none());
            assert!(controller.on_layout(&env).is_none());
        }
    }

    #[test]
    fn genuine_upward_move_during_stream_growth_pauses_follow() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));

        // No explicit wheel event: a scrollbar/accessibility jump while content is
        // growing must still count as reader movement. `delta_y = -30` is not the
        // layout compensation counterpart of `delta_h = +100`.
        let outcome = controller.on_scroll(&env, offset(570.0), geometry(1100.0, 400.0));
        assert_eq!(outcome.follow, Some(false));
        assert!(outcome.invalidate_navigation);
        assert!(outcome.commands.is_empty());
    }

    #[test]
    fn above_viewport_measurement_and_bottom_clamp_do_not_pause_follow() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));

        // NSH ScrollBy compensation for a row above the viewport: delta_y == delta_h.
        let outcome = controller.on_scroll(&env, offset(640.0), geometry(1040.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);
        assert!(outcome.commands.is_empty());

        // Shrinking content clamps the bottom edge without user intent.
        let outcome = controller.on_scroll(&env, offset(500.0), geometry(900.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);
        assert!(controller.at_latest());
    }

    #[test]
    fn programmatic_tail_reports_are_not_user_movement() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        assert!(matches!(
            controller.on_rows_mutated(&env, true),
            Some(ScrollCommand::ToEnd)
        ));

        // An intermediate report toward the new end belongs to our tail pin, even
        // though the programmatic guard has already been released.
        let outcome = controller.on_scroll(&env, offset(650.0), geometry(1300.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);
        assert!(outcome.commands.is_empty());

        let outcome = controller.on_scroll(&env, offset(900.0), geometry(1300.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(controller.at_latest());
    }

    #[test]
    fn anchor_correction_is_bounded_and_resets_after_landing() {
        let (row, _) = row_ids();
        let target = anchor(row, 12.0);
        let mut controller = ScrollController::new(0);
        let now = Instant::now();
        controller.hold_anchor(target);

        let first = controller.anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0);
        assert!(matches!(
            first,
            Some(ScrollCommand::ToIndex {
                index: 3,
                intra
            }) if (intra - 12.0).abs() < f32::EPSILON
        ));
        let second = controller.anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0);
        assert!(second.is_some());
        // The third mismatch exceeds the bounded correction attempt count.
        let third = controller.anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0);
        assert!(third.is_none());

        // A later probe that lands resets the budget.
        controller.hold_anchor(target);
        assert!(
            controller
                .anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0)
                .is_some()
        );
        assert!(
            controller
                .anchor_correction(now, true, false, true, 3, 12.0, 3, 12.0)
                .is_none()
        );
        assert!(
            controller
                .anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0)
                .is_some()
        );
    }

    #[test]
    fn disclosure_hold_blocks_tail_and_pauses_follow_when_growth_moves_the_end() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        let generation = controller.begin_disclosure_open(now);
        // Content grows below the viewport during the reveal animation.
        assert!(controller.on_rows_mutated(&env, true).is_none());
        let outcome = controller.on_scroll(&env, offset(600.0), geometry(1100.0, 400.0));
        assert_eq!(outcome.follow, Some(false));
        assert!(outcome.commands.is_empty());
        assert!(controller.disclosure_held(now + Duration::from_millis(100)));

        // The hold expires on its own even if the view's timer is late.
        controller.expire_disclosure_hold(generation, now + DISCLOSURE_HOLD);
        assert!(!controller.disclosure_held(now + DISCLOSURE_HOLD));
    }

    #[test]
    fn latest_request_clears_anchor_and_reasserts_tail() {
        let (row, _) = row_ids();
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.hold_anchor(anchor(row, 4.0));
        let command = controller.request_latest(&env);
        assert!(matches!(command, Some(ScrollCommand::ToEnd)));
        assert!(controller.anchor().is_none());
    }

    #[test]
    fn page_anchor_policy_preserves_top_pin_and_deep_row_without_false_intra_moves() {
        let mut controller = ScrollController::new(0);
        // Top-of-list older page prepend expects the exact top-edge intra offset.
        let top = controller.page_anchor_command(
            PageDirection::Earlier,
            false,
            true,
            2,
            8.0,
            false,
            Some((0, 0.0)),
            true,
        );
        assert!(matches!(top, Some(ScrollCommand::ToIndex { index: 2, .. })));
        // Deep scroll only corrects a row mismatch; approximate intra is not enough.
        let deep_ok = controller.page_anchor_command(
            PageDirection::Earlier,
            false,
            false,
            4,
            0.0,
            false,
            Some((4, 37.0)),
            true,
        );
        assert!(deep_ok.is_none());
        let deep_miss = controller.page_anchor_command(
            PageDirection::Earlier,
            false,
            false,
            4,
            0.0,
            false,
            Some((1, 10.0)),
            true,
        );
        assert!(matches!(
            deep_miss,
            Some(ScrollCommand::ToIndex { index: 4, .. })
        ));
        // Following readers always follow the tail policy, never a paused anchor.
        let following = controller.page_anchor_command(
            PageDirection::Earlier,
            true,
            true,
            2,
            8.0,
            false,
            Some((0, 0.0)),
            true,
        );
        assert!(following.is_none());
        // A newer page only corrects when the anchored row was replaced.
        assert!(
            controller
                .page_anchor_command(
                    PageDirection::Newer,
                    false,
                    false,
                    4,
                    0.0,
                    true,
                    Some((0, 0.0)),
                    true,
                )
                .is_some()
        );
        assert!(
            controller
                .page_anchor_command(
                    PageDirection::Newer,
                    false,
                    false,
                    4,
                    0.0,
                    false,
                    Some((0, 0.0)),
                    true,
                )
                .is_none()
        );
    }

    #[test]
    fn unrequested_revision_repin_is_not_user_movement() {
        let now = Instant::now();
        let env = env_at(now, false);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(0.0), geometry(1000.0, 400.0));

        // The row splice moved the offset and bumped the revision in one report.
        // That is NSH's anchoring, not the reader leaving the tail.
        let mut spliced = env;
        spliced.cache_revision = Some(5);
        let outcome = controller.on_scroll(&spliced, offset(100.0), geometry(1000.0, 400.0));
        assert!(!outcome.invalidate_navigation);
        assert!(outcome.follow.is_none());
        assert!(controller.spliced_underneath());

        // Moving toward newer rows (offset increasing) clears the latch.
        let outcome = controller.on_scroll(&spliced, offset(200.0), geometry(1000.0, 400.0));
        assert!(outcome.invalidate_navigation);
        assert!(!controller.spliced_underneath());
    }

    #[test]
    fn touch_swipe_away_from_tail_can_first_arrive_during_momentum() {
        let now = Instant::now();
        let mut env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        let size = geometry(1000.0, 400.0);
        controller.on_scroll(&env, offset(600.0), size);
        controller.drag_start(now);
        controller.drag_end(now);
        controller.momentum_start(now);
        let step = controller.on_scroll(&env, offset(588.0), size);
        assert_eq!(step.follow, Some(false));
        env.following = false;
        assert!(
            controller
                .on_scroll(&env, offset(514.0), size)
                .commands
                .is_empty()
        );
        controller.momentum_end(now);
        assert!(controller.scroll_end(&env).is_none());
        assert!(controller.on_rows_mutated(&env, true).is_none());
    }

    #[test]
    fn coasting_rebound_keeps_follow_and_retails_when_the_gesture_ends() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));

        // Trackpad gesture lands at the end, the stream grows, and the native
        // spring returns from past the end to the old edge: the reported
        // offset decreases while we are still following.
        controller.drag_start(now);
        controller.drag_end(now);
        // The extended content re-pins the offset from the old edge (600 to
        // 700, pure layout compensation), then the spring returns to the old
        // edge while the new extent stays taller (700 to 640).
        let outcome = controller.on_scroll(&env, offset(700.0), geometry(1100.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);
        let outcome = controller.on_scroll(&env, offset(640.0), geometry(1100.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);

        // Once the rebound settles at ScrollEnd, the still-following reading
        // requests the tail again instead of staying short of the end.
        let controller = std::cell::RefCell::new(controller);
        let applied = std::cell::Cell::new(false);
        super::super::finish_scroll(&controller, &env, &|commands| {
            let _guard = controller.borrow().enter_programmatic();
            assert!(matches!(commands, [ScrollCommand::ToEnd]));
            applied.set(true);
        });
        assert!(applied.get());
    }

    #[test]
    fn genuine_upward_move_without_coasting_still_pauses_follow() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        let outcome = controller.on_scroll(&env, offset(560.0), geometry(1100.0, 400.0));
        assert_eq!(outcome.follow, Some(false));
    }

    #[test]
    fn shrinking_content_at_the_tail_retains_follow() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
        let outcome = controller.on_scroll(&env, offset(540.0), geometry(940.0, 400.0));
        assert!(outcome.follow.is_none());
        assert!(!outcome.invalidate_navigation);
        assert!(controller.at_latest());
    }

    #[test]
    fn explicit_latest_overrides_an_in_flight_programmatic_restore() {
        let now = Instant::now();
        let env = env_at(now, true);
        let mut controller = ScrollController::new(0);
        let _guard = controller.enter_programmatic();
        assert!(matches!(
            controller.request_latest(&env),
            Some(ScrollCommand::ToEnd)
        ));
    }
}
