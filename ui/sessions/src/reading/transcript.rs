//! Retained transcript rendering, scroll position and saved-history demand.
mod paging;
mod preview;
#[cfg(test)]
mod tests;
pub use preview::captured_reading;
mod state;

use std::{
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use octarium_api::{ErrorCode, SessionKey};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::style::{dimension, space};
use octarium_ui_message::{
    navigation::{
        MAX_VIEWPORT_ROWS, Navigation, NavigationView, PublishedProjection, ViewportAnchor,
        ViewportSample,
    },
    rows::TranscriptRow,
    view::{Disclosures, Reading, RowStyle, TranscriptScrollAnchor, ViewCopy},
};

pub use self::state::admitted_source;
use self::state::{retire_disclosures, set_follow};

const FOLLOW_END_THRESHOLD: f32 = 24.0;
const USER_INPUT_GRACE: Duration = Duration::from_millis(250);
const COASTING_STEP_GRACE: Duration = Duration::from_millis(120);
const COASTING_IDLE_TIMEOUT: Duration = Duration::from_millis(150);
const ROW_MUTATION_GRACE: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, Default)]
enum TailScroll {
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
    fn report(
        self,
        remaining: f32,
        delta_y: f32,
        extent_changed_at_end: bool,
        has_user_input: bool,
    ) -> (Self, bool, bool) {
        if has_user_input {
            return (Self::Idle, false, false);
        }
        if let Self::Settling { since, retries } = self {
            // A host can omit the final report. Expire this correction window
            // so an untagged input cannot remain suppressed.
            if since.elapsed() >= Duration::from_millis(250) {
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
        // A delayed layout can publish the old target even if the preceding
        // scroll-to-end reported its landing. The stale target can overshoot
        // the measured end or still be short of it when a reply grows the tail.
        let requested = matches!(self, Self::Requested);
        let past_end =
            delta_y >= 0.0 && remaining < -space::XS && (requested || extent_changed_at_end);
        let moving_to_end =
            delta_y > 0.0 && remaining > space::XS && (requested || extent_changed_at_end);
        if past_end || moving_to_end {
            return (
                Self::Settling {
                    since: Instant::now(),
                    retries: 0,
                },
                true,
                false,
            );
        }
        // Shrink or row replacement clamp while following without user input must
        // not disengage auto-tail; retry settling to the measured bottom instead.
        if requested && delta_y < 0.0 && remaining > space::XS {
            return (
                Self::Settling {
                    since: Instant::now(),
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

fn should_pause_follow_on_upward_move(
    user_moved: bool,
    explicit_user_input: bool,
    same_geometry: bool,
    recent_row_mutation: bool,
    tail_was_active: bool,
    programmatic_depth: u32,
    remaining: f32,
) -> bool {
    if !user_moved || programmatic_depth > 0 {
        return false;
    }
    explicit_user_input
        || (same_geometry
            && !recent_row_mutation
            && !tail_was_active
            && remaining > FOLLOW_END_THRESHOLD)
}

/// One upward-reveal step: follow a pending target while layout frames outrun
/// the Scroll callback, but yield to a real user move outside that window.
fn disclosure_scroll_target(actual: f32, pending: f32, delta: f32) -> f32 {
    let base = if pending.is_finite() && actual <= pending + 2.0 && pending - actual <= 48.0 {
        pending
    } else {
        actual
    };
    // The platform clamps to the live content range; keeping the requested
    // target lets a later, taller layout catch up instead of losing growth.
    (base + delta).max(0.0)
}

/// Exact reading identity: session, history generation and row scope.
pub type ReadingSource = (SessionKey, Option<u64>, Option<u64>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryLoad {
    Idle,
    Loading,
    LoadingNewer,
    Failed(ErrorCode),
}

impl HistoryLoad {
    pub fn is_loading(self) -> bool {
        matches!(self, Self::Loading | Self::LoadingNewer)
    }

    pub fn is_loading_earlier(self) -> bool {
        matches!(self, Self::Loading)
    }
}

/// Published history fields used by the reader, independent of page custody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryReadStatus {
    pub load: HistoryLoad,
    pub stale: bool,
    pub cache_revision: u64,
    pub reader_revision: u64,
    /// Installed history pages. Zero means the pane still owns no paged window.
    pub pages: u64,
    /// The retained window slid away from the newest end: newer entries are
    /// parked behind it, or the followed tail was retired.
    pub has_newer: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryTrigger {
    /// Layout is filling space, not changing the reader’s follow intent.
    ViewportFill,
    /// The reader is moving into history or explicitly retrying a page.
    Reader,
}

/// Which end of the retained window a demand asks for. `Earlier` reads an older
/// page; `Newer` returns over history the window already parked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryDirection {
    Earlier,
    Newer,
}

#[derive(Clone)]
pub struct HistoryPaging {
    pub status: Memo<Option<HistoryReadStatus>>,
    pub has_earlier: Memo<bool>,
    /// Retained newer history exists below the window, or the tail was retired.
    pub has_newer: Memo<bool>,
    /// The visible window does not reach the observed live tail.
    pub detached: Memo<bool>,
    /// Dispatch generation admitted by the client. A stale demand is refused
    /// before enqueueing under a newer generation.
    pub request_generation: Memo<u64>,
    pub request: Rc<dyn Fn(u64, HistoryTrigger, HistoryDirection) -> Result<(), ErrorCode>>,
}

pub struct PagingFeedback {
    pub status: Option<Memo<Option<HistoryReadStatus>>>,
    pub has_earlier: Option<Memo<bool>>,
    pub detached: Option<Memo<bool>>,
    pub local_failure: Memo<bool>,
    pub at_start: ReadSignal<bool>,
    pub retry: Rc<dyn Fn()>,
    pub copy: ViewCopy,
}

#[derive(Clone)]
pub struct MessageNavigation {
    state: Memo<Option<NavigationView>>,
    projection: Memo<Option<PublishedProjection>>,
    generation: Signal<u64>,
    // JumpLatest advances this before issuing its command and scroll.
    local_jump: Signal<u64>,
    send: Rc<dyn Fn(Navigation)>,
}

impl MessageNavigation {
    pub fn new(
        state: Memo<Option<NavigationView>>,
        projection: Memo<Option<PublishedProjection>>,
        send: impl Fn(Navigation) + 'static,
    ) -> Self {
        Self {
            state,
            projection,
            generation: signal(0),
            local_jump: signal(0),
            send: Rc::new(send),
        }
    }
}

struct ScrollRestoreGuard(Rc<std::cell::Cell<u32>>);

impl ScrollRestoreGuard {
    fn enter(depth: Rc<std::cell::Cell<u32>>) -> Self {
        depth.set(depth.get().saturating_add(1));
        Self(depth)
    }
}

impl Drop for ScrollRestoreGuard {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

#[derive(Clone, Default)]
struct ScrollPhaseState {
    coasting: Rc<std::cell::Cell<bool>>,
    dragging: Rc<std::cell::Cell<bool>>,
    gesture: Rc<std::cell::Cell<u64>>,
    last_user_input_at: Rc<std::cell::Cell<Option<Instant>>>,
    last_scroll_move_at: Rc<std::cell::Cell<Option<Instant>>>,
    last_row_mutation_at: Rc<std::cell::Cell<Option<Instant>>>,
}

impl ScrollPhaseState {
    fn drag_start(&self) {
        let now = Instant::now();
        self.gesture.set(self.gesture.get().wrapping_add(1));
        self.dragging.set(true);
        self.coasting.set(false);
        self.last_user_input_at.set(Some(now));
        self.last_scroll_move_at.set(Some(now));
    }

    fn drag_end(&self) {
        let now = Instant::now();
        self.dragging.set(false);
        self.coasting.set(true);
        self.last_user_input_at.set(Some(now));
        self.last_scroll_move_at.set(Some(now));
    }

    fn mark_user_input(&self, now: Instant) {
        self.last_user_input_at.set(Some(now));
        self.last_scroll_move_at.set(Some(now));
    }

    fn mark_row_mutation(&self, now: Instant) {
        self.last_row_mutation_at.set(Some(now));
    }

    fn on_scroll_tick(&self, now: Instant) {
        if self.coasting.get() {
            let keep = self
                .last_scroll_move_at
                .get()
                .is_some_and(|at| now.saturating_duration_since(at) <= COASTING_IDLE_TIMEOUT);
            if keep {
                if self
                    .last_scroll_move_at
                    .get()
                    .is_some_and(|at| now.saturating_duration_since(at) <= COASTING_STEP_GRACE)
                {
                    self.last_user_input_at.set(Some(now));
                }
                self.last_scroll_move_at.set(Some(now));
            } else {
                self.coasting.set(false);
            }
        }
    }

    fn has_recent_user_input(&self, now: Instant) -> bool {
        self.dragging.get()
            || self.coasting.get()
            || self
                .last_user_input_at
                .get()
                .is_some_and(|at| now.saturating_duration_since(at) <= USER_INPUT_GRACE)
    }

    fn has_recent_row_mutation(&self, now: Instant) -> bool {
        self.last_row_mutation_at
            .get()
            .is_some_and(|at| now.saturating_duration_since(at) <= ROW_MUTATION_GRACE)
    }

    fn is_coasting(&self) -> bool {
        self.coasting.get()
    }

    fn clear_coasting(&self) {
        self.coasting.set(false);
    }

    fn interrupted(&self) {
        self.dragging.set(false);
        self.coasting.set(false);
    }
}

/// NSH already keeps the first surviving keyed row at its old inset. Only
/// intervene if that failed, if we need to clear overscroll, or if an old
/// fling would keep scrolling into the newly available range. Leave an
/// ongoing drag alone when the splice landed: the pointer still owns it.
fn prepend_correction(
    first_retained: usize,
    arrival_y: f32,
    post: Option<(usize, f32)>,
    coasting: bool,
) -> Option<(usize, f32)> {
    let at_top = paging::at_top_edge(arrival_y);
    let target = post.filter(|(index, _)| *index >= first_retained);
    if at_top {
        // At the old hard top we know the exact row/inset even if the
        // platform reported a negative offset during a rubber-band.
        let expected = (first_retained, paging::top_edge_intra(arrival_y));
        return (coasting
            || arrival_y < 0.0
            || target.is_none_or(|(index, intra)| {
                index != expected.0 || (intra - expected.1).abs() > 1.0
            }))
        .then_some(expected);
    }
    match target {
        Some(position) => coasting.then_some(position),
        None => Some((first_retained, paging::top_edge_intra(0.0))),
    }
}

async fn pin_to_index(
    list_ref: ElementRef,
    index: usize,
    intra: f32,
    still_valid: impl Fn() -> bool,
) {
    // Unmeasured rows above `index` fall back to `estimated_item_size`, so a
    // single `scroll_to_index` can land away from `index` when a large or
    // variable-height page arrives. Re-pin until the measured scroll position
    // matches `(index, intra)` or stops advancing.
    const MAX_PASSES: usize = 24;
    let mut prev = None;
    for _ in 0..MAX_PASSES {
        if !still_valid() {
            return;
        }
        list_ref.scroll_to_index(index as u32, percentage(0.0), px(-intra), false);
        let pos = list_ref.measure_scroll_position().await;
        if !still_valid() {
            return;
        }
        if let Some(pos) = pos
            && pos.index as usize == index
            && (pos.offset.0 - intra).abs() <= 1.0
        {
            break;
        }
        if pos.is_none() || prev == pos {
            break;
        }
        prev = pos;
    }
}

/// Shared by successive sources in one retained reading column and its jump control.
#[derive(Clone, Copy)]
pub struct ReadingState {
    disclosures: Disclosures,
    namespaces: Signal<HashMap<SessionKey, u64>>,
    intents: Signal<HashMap<ReadingSource, bool>>,
    at_latest: Signal<bool>,
    follow_request: Signal<u64>,
    list_ref: ElementRef,
}

impl ReadingState {
    pub fn new(transcript_ref: ElementRef) -> Self {
        Self {
            disclosures: signal(HashMap::new()),
            namespaces: signal(HashMap::new()),
            intents: signal(HashMap::new()),
            at_latest: signal(true),
            follow_request: signal(0),
            list_ref: transcript_ref,
        }
    }

    pub fn retire_disclosures(self, key: &SessionKey, namespace: u64, rows: &[TranscriptRow]) {
        // A temporarily empty projection is not proof of source retirement.
        if rows.is_empty() {
            return;
        }
        let previous = self
            .namespaces
            .with_untracked(|known| known.get(key).copied());
        if previous != Some(namespace) {
            self.namespaces.update(|known| {
                known.insert(key.clone(), namespace);
            });
        }
        retire_disclosures(self.disclosures, rows, namespace, previous);
    }

    pub fn set_follow(self, source: ReadingSource, following: bool) {
        set_follow(self.intents, source, following);
    }

    pub fn list_ref(self) -> ElementRef {
        self.list_ref
    }
}

/// Optional host callback when the visible transcript has laid out rows.
#[derive(Clone)]
pub struct ReadingViewportReady(pub std::rc::Rc<dyn Fn()>);

pub struct TranscriptContext {
    pub source: Memo<Option<ReadingSource>>,
    pub rows: Memo<Vec<TranscriptRow>>,
    pub reading: ReadingState,
    /// Pause automatic scroll and paging while a mounted reading is parked.
    pub active: Option<Memo<bool>>,
    pub paging: Option<HistoryPaging>,
    pub message_navigation: Option<MessageNavigation>,
    pub inset: Memo<f32>,
    pub copy: ViewCopy,
}

/// Scroll callbacks are owned by one complete source, independently of the
/// composer. Source replacement disposes queued callbacks on the old scroll.
pub fn transcript<Feedback: IntoElement>(
    captured: ReadingSource,
    context: TranscriptContext,
    feedback: impl FnOnce(PagingFeedback) -> Feedback,
) -> impl IntoElement {
    transcript_with_handoff(captured, context, None, feedback)
}

/// Restore a verified preview anchor once, only in the newly admitted reading.
pub fn transcript_with_handoff<Feedback: IntoElement>(
    captured: ReadingSource,
    context: TranscriptContext,
    handoff: Option<ViewportAnchor>,
    feedback: impl FnOnce(PagingFeedback) -> Feedback,
) -> impl IntoElement {
    transcript_inner(captured, context, handoff, false, feedback)
}

/// Restore a verified preview anchor and automatically load earlier history when
/// folded tail items do not fill a single viewport height.
pub fn transcript_with_handoff_autofill<Feedback: IntoElement>(
    captured: ReadingSource,
    context: TranscriptContext,
    handoff: Option<ViewportAnchor>,
    feedback: impl FnOnce(PagingFeedback) -> Feedback,
) -> impl IntoElement {
    transcript_inner(captured, context, handoff, true, feedback)
}

fn transcript_inner<Feedback: IntoElement>(
    captured: ReadingSource,
    context: TranscriptContext,
    handoff: Option<ViewportAnchor>,
    autofill_underflow: bool,
    feedback: impl FnOnce(PagingFeedback) -> Feedback,
) -> impl IntoElement {
    let TranscriptContext {
        source,
        rows,
        reading,
        active,
        paging,
        message_navigation,
        inset,
        copy,
    } = context;
    let active = active.unwrap_or_else(|| computed(|| true));
    let ReadingState {
        disclosures,
        intents,
        at_latest,
        follow_request,
        list_ref,
        ..
    } = reading;
    // A replacement source starts at its own reading position; the first scroll
    // event corrects this before it can hide a needed jump control.
    at_latest.set(true);
    let reading = Reading::new(rows);
    let last_offset = signal(Point::<Points>::default());
    let last_geometry = signal(None::<paging::ScrollGeometry>);
    let disclosure_scroll_hold = signal(0_u64);
    let scroll_paging = paging.clone();
    let feedback_paging = paging.clone();
    let at_start = signal(true);
    let at_newer_edge = signal(false);
    // The cache revision whose row set this reader already projected. A change
    // with no page fence of our own is someone else's splice (a newer slide or a
    // jump), and the offset report that follows is NSH re-pinning rows, not a
    // reader moving into history.
    let projected_revision = signal(
        paging
            .as_ref()
            .and_then(|paging| paging.status.get_untracked())
            .map_or(0, |status| status.cache_revision),
    );
    // Set while an external splice's re-pin reports offsets this reader did not
    // produce. Cleared as soon as the reader actually moves toward newer rows.
    let spliced_underneath = signal(false);
    // Whether this reader admitted an older page it has not projected yet. Only
    // that admission explains a revision change the reader asked for, so any
    // other change is a splice underneath them.
    let earlier_demand_admitted = signal(false);
    let navigation = message_navigation
        .as_ref()
        .map_or_else(|| signal(0_u64), |navigation| navigation.generation);
    let local_jump = message_navigation
        .as_ref()
        .map_or_else(|| signal(0_u64), |navigation| navigation.local_jump);
    let restoring_position = std::rc::Rc::new(std::cell::Cell::new(false));
    let programmatic_scroll = Rc::new(std::cell::Cell::new(0_u32));
    let auto_tail_pending = Rc::new(std::cell::Cell::new(TailScroll::Idle));
    let follow_source = captured.clone();
    if let Some(saved) = message_navigation
        .as_ref()
        .and_then(|navigation| navigation.state.get_untracked())
    {
        set_follow(
            intents,
            captured.clone(),
            saved.following && handoff.is_none(),
        );
    }
    // New sources follow initially; returning to a paused source never silently
    // resumes. These are intents only, not a claim of restored reading geometry.
    let follow = computed(move || {
        intents.with(|states| states.get(&follow_source).copied().unwrap_or(true))
    });
    let scroll_source = captured.clone();
    let layout_source = captured.clone();
    let direction_revision = Rc::new(std::cell::Cell::new(0_u64));
    let downward_direction = Rc::new(std::cell::Cell::new(0_u64));
    let restore_downward = downward_direction.clone();
    let burst = Rc::new(std::cell::RefCell::new(paging::UpwardBurst::default()));
    let downward_burst = Rc::new(std::cell::RefCell::new(paging::UpwardBurst::default()));
    let scroll_phase = ScrollPhaseState::default();
    // Keep the page in custody until its rows and the viewport have settled.
    let prepend = signal(None::<paging::Prepend>);
    let prepend_id = Rc::new(std::cell::Cell::new(0_u64));
    let restoring_prepend = std::cell::Cell::new(None);
    let saw_loading = Rc::new(std::cell::Cell::new(None));
    let effect_saw_loading = saw_loading.clone();
    let restore_source = captured.clone();
    let restore_paging = scroll_paging.clone();
    let restore_navigation = message_navigation.clone();
    let restore_programmatic = programmatic_scroll.clone();
    let restore_burst = burst.clone();
    let restore_downward_burst = downward_burst.clone();
    let restore_phase = scroll_phase.clone();
    let reading_owner = Owner::current();
    effect(move || {
        let Some(page) = prepend.get() else {
            return;
        };
        let Some(paging) = &restore_paging else {
            return;
        };
        let status = paging.status.get();
        if !active.get()
            || source.get().as_ref() != Some(&restore_source)
            || paging.request_generation.get() != page.fence.request
            || restore_navigation
                .as_ref()
                .map_or(0, |nav| nav.local_jump.get())
                != page.fence.local_jump_epoch
            || restore_navigation
                .as_ref()
                .and_then(|nav| nav.state.get())
                .map_or(0, |state| state.latest_revision)
                != page.fence.jump_epoch
            || status.as_ref().map(|status| status.reader_revision) != page.fence.reader_revision
        {
            prepend.set(None);
            return;
        }
        if status.is_some_and(|status| status.load.is_loading()) {
            effect_saw_loading.set(Some(page.id));
            return;
        }
        let revision = status.as_ref().map_or(0, |status| status.cache_revision);
        let has_direction = match page.direction {
            paging::PageDirection::Earlier => paging.has_earlier.get(),
            paging::PageDirection::Newer => paging.has_newer.get(),
        };
        if revision == page.fence.cache_revision {
            if effect_saw_loading.get() == Some(page.id)
                || !has_direction
                || (status.is_some_and(|status| matches!(status.load, HistoryLoad::Failed(_)))
                    && !page.retrying_failure)
            {
                prepend.set(None);
            }
            return;
        }
        if restoring_prepend.replace(Some(page.id)) == Some(page.id) {
            return;
        }
        let arrival_y = last_offset.get_untracked().y.0;
        let gesture = restore_phase.gesture.get();
        let nav_gen = navigation.get_untracked();
        let downward = restore_downward.clone();
        let restore_programmatic = restore_programmatic.clone();
        let restore_burst = restore_burst.clone();
        let restore_downward_burst = restore_downward_burst.clone();
        let restore_phase = restore_phase.clone();
        let restore_source = restore_source.clone();
        reading_owner.run(|| {
            spawn(async move {
                let post = list_ref.measure_scroll_position().await;
                if prepend.get_untracked() != Some(page) {
                    return;
                }
                let same_position = || {
                    active.get_untracked()
                        && source.get_untracked().as_ref() == Some(&restore_source)
                        && !follow.get_untracked()
                        && local_jump.get_untracked() == page.fence.local_jump_epoch
                        && navigation.get_untracked() == nav_gen
                        && restore_phase.gesture.get() == gesture
                };
                if page.direction == paging::PageDirection::Earlier
                    && same_position()
                    && let Some(first_row) = page.first_row
                    && let Some(index) =
                        rows.with_untracked(|rows| paging::resolve_anchor_index(rows, first_row))
                    && index > 0
                    && let Some((index, intra)) = prepend_correction(
                        index,
                        arrival_y,
                        post.map(|pos| (pos.index as usize, pos.offset.0)),
                        restore_phase.is_coasting(),
                    )
                {
                    let _guard = ScrollRestoreGuard::enter(restore_programmatic.clone());
                    restore_phase.interrupted();
                    // The absolute command interrupts momentum. NSH pins this
                    // index itself as estimated sizes become real measurements.
                    list_ref.scroll_to_index(index as u32, percentage(0.0), px(-intra), false);
                    let _ = list_ref.measure_scroll_position().await;
                }
                if page.direction == paging::PageDirection::Newer
                    && same_position()
                    && downward.get() == page.fence.direction_revision
                    && let Some(anchor) = page.anchor
                    && let Some((index, replaced_id)) = rows.with_untracked(|rows| {
                        let index = paging::resolve_anchor_index(rows, anchor)?;
                        let replaced = rows.get(index).is_none_or(|row| row.id != anchor.row);
                        Some((index, replaced))
                    })
                    && replaced_id
                    && post.is_none_or(|pos| (pos.index as usize).abs_diff(index) > 1)
                {
                    let _guard = ScrollRestoreGuard::enter(restore_programmatic);
                    restore_phase.interrupted();
                    pin_to_index(list_ref, index, anchor.intra, || {
                        same_position()
                            && prepend.get_untracked() == Some(page)
                            && downward.get() == page.fence.direction_revision
                    })
                    .await;
                }
                if prepend.get_untracked() == Some(page) {
                    // Re-arm once the settled viewport is outside the trigger
                    // edge and not still coasting on the previous fling.
                    match page.direction {
                        paging::PageDirection::Earlier
                            if !restore_phase.is_coasting() && !at_start.get_untracked() =>
                        {
                            restore_burst.borrow_mut().leave_edge();
                        }
                        paging::PageDirection::Newer
                            if !restore_phase.is_coasting() && !at_newer_edge.get_untracked() =>
                        {
                            restore_downward_burst.borrow_mut().leave_edge();
                        }
                        _ => {}
                    }
                    prepend.set(None);
                }
            })
        });
    });
    let saved_navigation = message_navigation.clone();
    let saved_paging = paging.clone();
    let saved_source = captured.clone();
    let restored = std::rc::Rc::new(std::cell::Cell::new(false));
    let latest_revision = std::rc::Rc::new(std::cell::Cell::new(
        saved_navigation
            .as_ref()
            .and_then(|navigation| navigation.state.get_untracked())
            .map_or(0, |state| state.latest_revision),
    ));
    let saved_restored = restored.clone();
    let restoring = restoring_position;
    let saved_programmatic = programmatic_scroll.clone();
    let restore_attempt = signal(0_u64);
    let restore_user_generation = navigation.get_untracked();
    effect(move || {
        if !active.get() {
            return;
        }
        let _ = restore_attempt.get();
        let Some(saved) = saved_navigation
            .as_ref()
            .and_then(|navigation| navigation.state.get())
        else {
            return;
        };
        let current_keys = rows.with(|rows| rows.iter().map(|row| row.id).collect::<Vec<_>>());
        if current_keys.is_empty() {
            return;
        }
        let jump = saved.latest_revision > latest_revision.get();
        if (!jump && restored.get()) || restoring.replace(true) {
            return;
        }
        let source_id = saved_source.clone();
        if jump {
            prepend.set(None);
            set_follow(intents, source_id.clone(), true);
        }
        let generation = navigation.get_untracked();
        let restoring = restoring.clone();
        let restored = restored.clone();
        let latest_revision = latest_revision.clone();
        let saved_navigation = saved_navigation.clone();
        let saved_paging = saved_paging.clone();
        let saved_programmatic = saved_programmatic.clone();
        reading_owner.run(|| {
            spawn(async move {
                let _ = list_ref.measure_scroll_position().await;
                restoring.set(false);
                if !active.get_untracked() || source.get_untracked().as_ref() != Some(&source_id) {
                    return;
                }
                if navigation.get_untracked() != generation {
                    // A later JumpLatest still needs its own post-splice command;
                    // direct user navigation cancels only the old restoration.
                    if saved_navigation
                        .as_ref()
                        .and_then(|navigation| navigation.state.get_untracked())
                        .is_some_and(|next| next.latest_revision > saved.latest_revision)
                    {
                        restore_attempt.update(|attempt| *attempt = attempt.wrapping_add(1));
                    } else {
                        restored.set(true);
                    }
                    return;
                }
                if !jump && generation != restore_user_generation {
                    if saved_navigation
                        .as_ref()
                        .and_then(|navigation| navigation.state.get_untracked())
                        .is_some_and(|next| next.latest_revision > saved.latest_revision)
                    {
                        restore_attempt.update(|attempt| *attempt = attempt.wrapping_add(1));
                    } else {
                        restored.set(true);
                    }
                    return;
                }
                if !rows.with_untracked(|rows| rows.iter().map(|row| row.id).eq(current_keys)) {
                    restore_attempt.update(|attempt| *attempt = attempt.wrapping_add(1));
                    return;
                }
                if prepend.get_untracked().is_some() {
                    // The cache-revision effect owns this splice; its measured
                    // edge anchor is newer than the debounced navigation report.
                    if !jump {
                        latest_revision.set(saved.latest_revision);
                        restored.set(true);
                    }
                } else if !jump
                    && let Some(anchor) = handoff
                    && let Some(index) =
                        rows.with_untracked(|rows| rows.iter().position(|row| row.id == anchor.row))
                {
                    set_follow(intents, source_id.clone(), false);
                    restoring.set(true);
                    let _programmatic = ScrollRestoreGuard::enter(saved_programmatic);
                    latest_revision.set(saved.latest_revision);
                    restored.set(true);
                    pin_to_index(list_ref, index, anchor.intra, || {
                        active.get_untracked()
                            && source.get_untracked().as_ref() == Some(&source_id)
                            && navigation.get_untracked() == generation
                    })
                    .await;
                    restoring.set(false);
                    if navigation.get_untracked() == generation
                        && active.get_untracked()
                        && let Some(navigation) = &saved_navigation
                    {
                        (navigation.send)(Navigation::Follow(false));
                    }
                } else if !jump
                    && !saved.following
                    && let Some(anchor) = saved.anchor
                    && let Some(index) =
                        rows.with_untracked(|rows| rows.iter().position(|row| row.id == anchor.row))
                {
                    let _programmatic = ScrollRestoreGuard::enter(saved_programmatic);
                    latest_revision.set(saved.latest_revision);
                    restored.set(true);
                    pin_to_index(list_ref, index, anchor.intra, || {
                        active.get_untracked()
                            && source.get_untracked().as_ref() == Some(&source_id)
                            && navigation.get_untracked() == generation
                    })
                    .await;
                } else {
                    let _programmatic = ScrollRestoreGuard::enter(saved_programmatic);
                    latest_revision.set(saved.latest_revision);
                    restored.set(true);
                    set_follow(intents, source_id.clone(), true);
                    if !jump
                        && !saved.following
                        && let Some(navigation) = saved_navigation
                    {
                        if saved_paging.is_some_and(|paging| paging.detached.get_untracked()) {
                            navigation
                                .local_jump
                                .update(|epoch| *epoch = epoch.wrapping_add(1));
                            (navigation.send)(Navigation::JumpLatest);
                            return;
                        }
                        (navigation.send)(Navigation::Follow(true));
                    }
                    list_ref.scroll_to_end(false);
                    let _ = list_ref.measure_scroll_position().await;
                    // Materializing the last rows can change the virtual extent
                    // while the programmatic scroll guard is active.
                    if active.get_untracked()
                        && source.get_untracked().as_ref() == Some(&source_id)
                        && navigation.get_untracked() == generation
                    {
                        list_ref.scroll_to_end(false);
                        let _ = list_ref.measure_scroll_position().await;
                    }
                }
            })
        });
    });
    // Report a logical row + intra-row offset, never a historical pixel offset.
    // Coalesce wheel/layout bursts and reject asynchronous results after a newer
    // navigation, source switch or JumpLatest.
    let viewable = signal(None::<(usize, usize)>);
    // Protect the reader's global session position on *any* prepend of older
    // rows — including when prefetch didn't trigger before hitting top, a page
    // arrived from a background reload/retry, or a request fence rotated in
    // flight. Always anchors against the reader's actual arrival-time offset.
    let prev_first_row = std::cell::RefCell::new(None::<paging::EdgeAnchor>);
    let untracked_prepend_epoch = Rc::new(std::cell::Cell::new(0_u64));
    let guard_source = captured.clone();
    let guard_programmatic = programmatic_scroll.clone();
    let guard_restored = saved_restored.clone();
    let guard_navigation = message_navigation.clone();
    let guard_phase = scroll_phase.clone();
    effect(move || {
        let (first_now, shifted_to) = rows.with(|rows| {
            let current_y = last_offset.get_untracked().y.0;
            let first = paging::edge_anchor_at(
                rows,
                0,
                paging::top_edge_intra(current_y),
                current_y.max(0.0),
            );
            let shifted = prev_first_row.borrow().and_then(|previous| {
                let index = paging::resolve_anchor_index(rows, previous)?;
                (index > 0).then_some(previous)
            });
            (first, shifted)
        });
        *prev_first_row.borrow_mut() = first_now;
        let Some(previous_first) = shifted_to else {
            return;
        };
        let has_pending_bookmark = !guard_restored.get()
            && guard_navigation
                .as_ref()
                .and_then(|nav| nav.state.get_untracked())
                .is_some_and(|state| state.anchor.is_some());
        if !active.get_untracked()
            || source.get_untracked().as_ref() != Some(&guard_source)
            || follow.get_untracked()
            || prepend.get_untracked().is_some()
            || has_pending_bookmark
        {
            return;
        }
        let arrival_y = last_offset.get_untracked().y.0;
        let gesture = guard_phase.gesture.get();
        let nav_gen = navigation.get_untracked();
        let jump_epoch = local_jump.get_untracked();
        let epoch = untracked_prepend_epoch.get().wrapping_add(1);
        untracked_prepend_epoch.set(epoch);
        let guard_epoch = untracked_prepend_epoch.clone();
        let guard_source = guard_source.clone();
        let guard_programmatic = guard_programmatic.clone();
        let guard_phase = guard_phase.clone();
        reading_owner.run(|| {
            spawn(async move {
                let post = {
                    let _splice_guard = ScrollRestoreGuard::enter(guard_programmatic.clone());
                    list_ref.measure_scroll_position().await
                };
                let still_valid = || {
                    active.get_untracked()
                        && source.get_untracked().as_ref() == Some(&guard_source)
                        && !follow.get_untracked()
                        && prepend.get_untracked().is_none()
                        && local_jump.get_untracked() == jump_epoch
                        && navigation.get_untracked() == nav_gen
                        && guard_epoch.get() == epoch
                        && guard_phase.gesture.get() == gesture
                };
                if !still_valid() {
                    return;
                }
                let Some(index) =
                    rows.with_untracked(|rows| paging::resolve_anchor_index(rows, previous_first))
                else {
                    return;
                };
                if index == 0 {
                    return;
                }
                if let Some((index, intra)) = prepend_correction(
                    index,
                    arrival_y,
                    post.map(|pos| (pos.index as usize, pos.offset.0)),
                    guard_phase.is_coasting(),
                ) {
                    let _guard = ScrollRestoreGuard::enter(guard_programmatic);
                    guard_phase.interrupted();
                    list_ref.scroll_to_index(index as u32, percentage(0.0), px(-intra), false);
                    let _ = list_ref.measure_scroll_position().await;
                }
            })
        });
    });
    let reporting = std::rc::Rc::new(std::cell::Cell::new(false));
    let report_navigation = message_navigation.clone();
    let report_source = captured.clone();
    let report_viewport = Rc::new(move || {
        if !active.get_untracked() || report_navigation.is_none() || reporting.replace(true) {
            return;
        }
        let reporting = reporting.clone();
        let report_navigation = report_navigation.clone();
        let report_source = report_source.clone();
        reading_owner.run(|| {
            spawn(async move {
                loop {
                    nsh_core::element::timer(std::time::Duration::from_millis(100)).await;
                    let Some((start, end)) = viewable.get_untracked().filter(|_| {
                        active.get_untracked()
                            && source.get_untracked().as_ref() == Some(&report_source)
                    }) else {
                        reporting.set(false);
                        return;
                    };
                    let Some(report_navigation) = report_navigation.as_ref() else {
                        reporting.set(false);
                        return;
                    };
                    let Some(projection) = report_navigation.projection.get_untracked() else {
                        reporting.set(false);
                        return;
                    };
                    let generation = navigation.get_untracked();
                    let jump = report_navigation.local_jump.get_untracked();
                    let following = follow.get_untracked();
                    let before = last_offset.get_untracked();
                    let geometry = last_geometry.get_untracked();
                    let current_keys = rows
                        .with_untracked(|rows| rows.iter().map(|row| row.id).collect::<Vec<_>>());
                    let measured_at = std::time::Instant::now();
                    let position = list_ref.measure_scroll_position().await;
                    if !active.get_untracked()
                        || source.get_untracked().as_ref() != Some(&report_source)
                    {
                        reporting.set(false);
                        return;
                    }
                    if report_navigation.projection.get_untracked().as_ref() != Some(&projection)
                        || report_navigation.local_jump.get_untracked() != jump
                        || follow.get_untracked() != following
                        || navigation.get_untracked() != generation
                        || last_offset.get_untracked() != before
                        || last_geometry.get_untracked() != geometry
                        || viewable.get_untracked() != Some((start, end))
                        || !rows.with_untracked(|rows| {
                            rows.iter()
                                .map(|row| row.id)
                                .eq(current_keys.iter().copied())
                        })
                    {
                        // The in-flight measurement coalesced the newer scroll
                        // or projection notification. Measure that state instead.
                        continue;
                    }
                    reporting.set(false);
                    let Some(position) = position else { return };
                    let Some(&row) = current_keys.get(position.index as usize) else {
                        return;
                    };
                    let Some(visible) = current_keys.get(start..=end) else {
                        return;
                    };
                    if visible.len() <= MAX_VIEWPORT_ROWS {
                        (report_navigation.send)(Navigation::Viewport {
                            sample: ViewportSample {
                                anchor: ViewportAnchor {
                                    row,
                                    intra: position.offset.0,
                                },
                                visible: visible.to_vec(),
                                following,
                            },
                            projection,
                            measured_at,
                        });
                    }
                    return;
                }
            })
        });
    });
    if let Some(navigation) = &message_navigation {
        let projection = navigation.projection;
        let report = report_viewport.clone();
        effect(move || {
            if active.get() && projection.get().is_some() && viewable.get().is_some() {
                report();
            }
        });
    }
    let demand_source = captured.clone();
    let demand_paging = scroll_paging.clone();
    let demand_navigation = message_navigation.clone();
    let demand_burst = burst.clone();
    let request_direction = direction_revision.clone();
    let request_prepend_id = prepend_id.clone();
    let measuring = std::rc::Rc::new(std::cell::Cell::new(false));
    // A refused admission never reaches the pager lane, so its retry surface
    // reads this scope instead of a load status. It names the generation, cache
    // revision and local JumpLatest epoch that refused: a later page, connection
    // or user jump makes it stale and dismisses the surface.
    let local_failure = signal(None::<paging::FailureScope>);
    let failure_paging = scroll_paging.clone();
    let failure_navigation = message_navigation.clone();
    let local_failed = computed(move || {
        let Some(stored) = local_failure.get() else {
            return false;
        };
        let Some(paging) = failure_paging.as_ref() else {
            return false;
        };
        let status = paging.status.get();
        stored
            == paging::FailureScope {
                request: paging.request_generation.get(),
                cache_revision: status.as_ref().map_or(0, |status| status.cache_revision),
                reader_revision: status.as_ref().map(|status| status.reader_revision),
                jump_epoch: failure_navigation
                    .as_ref()
                    .and_then(|navigation| navigation.state.get())
                    .map_or(0, |state| state.latest_revision),
                local_jump_epoch: local_jump.get(),
            }
    });
    let admit_earlier: std::rc::Rc<dyn Fn(bool, bool)> = {
        const MAX_UNDERFLOW_PAGES: u8 = 3;
        let underflow_pages = Rc::new(std::cell::Cell::new(0_u8));
        let underflow_restored = saved_restored.clone();
        let underflow_navigation = demand_navigation.clone();
        std::rc::Rc::new(move |explicit_retry, underflow_fill| {
            if !active.get_untracked() || prepend.get_untracked().is_some() {
                return;
            }
            if underflow_fill {
                if !autofill_underflow || underflow_pages.get() >= MAX_UNDERFLOW_PAGES {
                    return;
                }
                let has_pending_bookmark = !underflow_restored.get()
                    && underflow_navigation
                        .as_ref()
                        .and_then(|nav| nav.state.get_untracked())
                        .is_some_and(|state| state.anchor.is_some());
                if has_pending_bookmark {
                    return;
                }
            }
            // One measurement per source: overlapping wheel and offset callbacks,
            // including explicit retry, must not queue a second page demand.
            let Some(measurement) = paging::MeasurementGuard::acquire(measuring.clone()) else {
                return;
            };
            let Some(paging) = demand_paging.clone() else {
                return;
            };
            if source.get_untracked().as_ref() != Some(&demand_source)
                || !paging::can_request(
                    paging.has_earlier.get_untracked(),
                    paging.status.get_untracked().map(|status| status.load),
                    explicit_retry,
                )
            {
                return;
            }
            let revision = paging
                .status
                .get_untracked()
                .map(|status| status.cache_revision)
                .unwrap_or(0);
            if !explicit_retry && !underflow_fill && !demand_burst.borrow().available() {
                return;
            }
            // Everything one demand is fenced by is snapshotted here, before the
            // measurement awaits: the published JumpLatest epoch, the local one the
            // jump button advances synchronously, the dispatch generation the
            // command must carry, and the cache revision the measurement names.
            let admission = paging::DemandFence {
                jump_epoch: demand_navigation
                    .as_ref()
                    .and_then(|navigation| navigation.state.get_untracked())
                    .map_or(0, |state| state.latest_revision),
                local_jump_epoch: local_jump.get_untracked(),
                request: paging.request_generation.get_untracked(),
                cache_revision: revision,
                reader_revision: paging
                    .status
                    .get_untracked()
                    .map(|status| status.reader_revision),
                direction_revision: request_direction.get(),
            };
            let scope = paging::FailureScope {
                request: admission.request,
                cache_revision: admission.cache_revision,
                reader_revision: admission.reader_revision,
                jump_epoch: admission.jump_epoch,
                local_jump_epoch: admission.local_jump_epoch,
            };
            // A refusal stays refused for its own scope; re-demanding it on every
            // wheel tick would just refill the mailbox. Explicit retry is the
            // reader's decision and bypasses this gate.
            if paging::locally_failed(local_failure.get_untracked(), scope, explicit_retry) {
                return;
            }
            let id = request_prepend_id.get().wrapping_add(1);
            request_prepend_id.set(id);
            let retrying_failure = paging
                .status
                .get_untracked()
                .is_some_and(|status| matches!(status.load, HistoryLoad::Failed(_)));
            let commit = {
                let demand_source = demand_source.clone();
                let demand_burst = demand_burst.clone();
                let underflow_pages = underflow_pages.clone();
                move || {
                    let current_y = last_offset.get_untracked().y.0;
                    let (anchor, first_row) = rows.with_untracked(|rows| {
                        let first = paging::edge_anchor_at(
                            rows,
                            0,
                            paging::top_edge_intra(current_y),
                            current_y.max(0.0),
                        );
                        let anchor =
                            paging::visible_edge_anchor(rows, viewable.get_untracked(), current_y);
                        (anchor, first)
                    });
                    earlier_demand_admitted.set(true);
                    prepend.set(Some(paging::Prepend {
                        id,
                        direction: paging::PageDirection::Earlier,
                        fence: admission,
                        anchor,
                        first_row,
                        retrying_failure,
                    }));
                    if underflow_fill {
                        underflow_pages.set(underflow_pages.get().saturating_add(1));
                    } else {
                        // The pause rides the accepted history command itself, so
                        // this action never enqueues a second command here.
                        navigation.update(|generation| *generation = generation.wrapping_add(1));
                        set_follow(intents, demand_source.clone(), false);
                        demand_burst.borrow_mut().consume_current();
                    }
                    local_failure.set(None);
                }
            };
            let trigger = if underflow_fill {
                HistoryTrigger::ViewportFill
            } else {
                HistoryTrigger::Reader
            };
            match (paging.request)(admission.request, trigger, HistoryDirection::Earlier) {
                Ok(()) => {
                    commit();
                    if retrying_failure {
                        let retry_prepend = prepend;
                        let retry_saw_loading = saw_loading.clone();
                        reading_owner.run(|| {
                            spawn(async move {
                                nsh_core::element::timer(std::time::Duration::from_millis(500))
                                    .await;
                                if retry_prepend
                                    .get_untracked()
                                    .is_some_and(|page| page.id == id)
                                    && retry_saw_loading.get() != Some(id)
                                {
                                    retry_prepend.set(None);
                                }
                            })
                        });
                    }
                    return;
                }
                Err(code) if paging::may_retry_admission(0, code) => {}
                Err(_) => {
                    local_failure.set(Some(scope));
                    return;
                }
            }
            let demand_navigation = demand_navigation.clone();
            let demand_source = demand_source.clone();
            let demand_direction = request_direction.clone();
            // One admission retry for a momentarily full local mailbox.
            reading_owner.run(|| {
                spawn(async move {
                    let _measurement = measurement;
                    nsh_core::element::timer(std::time::Duration::from_millis(50)).await;
                    if !active.get_untracked() {
                        return;
                    }
                    let status = paging.status.get_untracked();
                    if !paging::demand_accepted(
                        admission,
                        paging::DemandFence {
                            jump_epoch: demand_navigation
                                .as_ref()
                                .and_then(|navigation| navigation.state.get_untracked())
                                .map_or(0, |state| state.latest_revision),
                            local_jump_epoch: local_jump.get_untracked(),
                            request: paging.request_generation.get_untracked(),
                            cache_revision: status
                                .as_ref()
                                .map_or(0, |status| status.cache_revision),
                            reader_revision: status.as_ref().map(|status| status.reader_revision),
                            direction_revision: demand_direction.get(),
                        },
                        source.get_untracked().as_ref() == Some(&demand_source),
                        explicit_retry || underflow_fill,
                        at_start.get_untracked(),
                        paging.has_earlier.get_untracked(),
                        status.map(|status| status.load),
                    ) {
                        return;
                    }
                    match (paging.request)(admission.request, trigger, HistoryDirection::Earlier) {
                        Ok(()) => commit(),
                        Err(_) => local_failure.set(Some(scope)),
                    }
                })
            });
        })
    };
    let request: std::rc::Rc<dyn Fn(bool)> = {
        let admit = admit_earlier.clone();
        std::rc::Rc::new(move |explicit_retry| admit(explicit_retry, false))
    };
    let underflow_prefetch: std::rc::Rc<dyn Fn()> = {
        let admit = admit_earlier;
        std::rc::Rc::new(move || admit(false, true))
    };
    if autofill_underflow && let Some(paging) = &scroll_paging {
        let has_earlier = paging.has_earlier;
        let status = paging.status;
        let fill = underflow_prefetch.clone();
        effect(move || {
            let _ = prepend.get();
            let _ = rows.with(|rows| rows.len());
            // A pane that cannot fill its viewport asks for one upward page,
            // whether or not it follows: after a reconnect the live window is
            // often shorter than the pane and older history is the only way to
            // fill it. The pager revision is the fill's latch. It lives in
            // published state, so a repaint that rebuilds this closure cannot
            // re-admit the fill for every completed stream item; a following
            // prefix that later loses its proof is released, not re-read.
            if active.get()
                && status.get().is_none_or(|status| status.pages == 0)
                && has_earlier.get()
                && let Some(geometry) = last_geometry.get()
                && geometry.viewport.height.0 > 0.0
                && geometry.content.height.0 + space::XS < geometry.viewport.height.0
            {
                fill();
            }
        });
    }
    let prefetch = request.clone();
    let wheel_prefetch = request.clone();
    let load_more_prefetch = request.clone();
    let load_more_source = captured.clone();
    let load_more_burst = burst.clone();
    let wheel_source = captured.clone();
    let wheel_direction = direction_revision.clone();
    let wheel_downward_direction = downward_direction.clone();
    let wheel_burst = burst.clone();
    let wheel_downward_burst = downward_burst.clone();
    let wheel_navigation = message_navigation.clone();
    let scroll_reporting = report_viewport.clone();
    let scroll_navigation = message_navigation.clone();
    let scroll_direction = direction_revision;
    let scroll_downward_direction = downward_direction;
    let scroll_burst = burst.clone();
    let scroll_downward_burst = downward_burst.clone();
    // A newer demand reads history the window already parked, so it needs no
    // fold: appending below never moves the rows the reader is looking at. One
    // demand per downward gesture, and none while an older measurement is live.
    let scroll_downward_prefetch: std::rc::Rc<dyn Fn()> = {
        let node_burst = downward_burst.clone();
        let node_paging = scroll_paging.clone();
        let node_source = captured.clone();
        std::rc::Rc::new(move || {
            if !active.get_untracked() || prepend.get_untracked().is_some() {
                return;
            }
            let Some(paging) = node_paging.clone() else {
                return;
            };
            if source.get_untracked().as_ref() != Some(&node_source) {
                return;
            }
            let status = paging.status.get_untracked();
            if !paging::can_request(
                paging.has_newer.get_untracked(),
                status.map(|status| status.load),
                false,
            ) {
                return;
            }
            if !node_burst.borrow().available() {
                return;
            }
            let generation = paging.request_generation.get_untracked();
            if (paging.request)(generation, HistoryTrigger::Reader, HistoryDirection::Newer).is_ok()
            {
                node_burst.borrow_mut().consume_current();
            }
        })
    };
    let scroll_newer_demand = scroll_downward_prefetch;
    let momentum_end_burst = burst.clone();
    let momentum_end_downward_burst = downward_burst.clone();
    let scroll_end_burst = burst;
    let scroll_end_downward_burst = downward_burst;
    let scroll_programmatic = programmatic_scroll.clone();
    let scroll_auto_tail = auto_tail_pending.clone();
    let wheel_auto_tail = auto_tail_pending.clone();
    let drag_auto_tail = auto_tail_pending.clone();
    let key_auto_tail = auto_tail_pending.clone();
    let layout_auto_tail = auto_tail_pending.clone();
    let anchor_tail = auto_tail_pending.clone();
    let wheel_restored = saved_restored;
    let initial_following = follow.get_untracked() && handoff.is_none();
    let active_tail = layout_auto_tail.clone();
    let active_source = captured.clone();
    let anchor_list_ref = list_ref;
    let anchor_programmatic = programmatic_scroll.clone();
    let anchor_phase = scroll_phase.clone();
    let disclosure_offset = last_offset;
    let disclosure_list = list_ref;
    let disclosure_target = Rc::new(std::cell::Cell::new(f32::NAN));
    provide_context(TranscriptScrollAnchor {
        list_ref: anchor_list_ref,
        scroll_by: std::rc::Rc::new(move |delta| {
            let actual = disclosure_offset.get_untracked().y.0;
            let target = disclosure_scroll_target(actual, disclosure_target.get(), delta);
            disclosure_target.set(target);
            disclosure_list.scroll_to_offset(px(target), false);
        }),
        scroll_to_end: std::rc::Rc::new(move || {
            anchor_phase.clear_coasting();
            anchor_tail.set(anchor_tail.get().request());
            let _guard = ScrollRestoreGuard::enter(anchor_programmatic.clone());
            anchor_list_ref.scroll_to_end(false);
        }),
        at_bottom_with_surplus: std::rc::Rc::new(move || {
            let offset_y = last_offset.get_untracked().y.0;
            if offset_y <= space::XS {
                return false;
            }
            if at_latest.get_untracked() {
                return true;
            }
            last_geometry.get_untracked().is_some_and(|geometry| {
                geometry.content.height.0 - geometry.viewport.height.0 - offset_y <= space::MD
            })
        }),
        on_disclosure_opened: std::rc::Rc::new(move || {
            let generation = disclosure_scroll_hold
                .get_untracked()
                .wrapping_add(1)
                .max(1);
            disclosure_scroll_hold.set(generation);
            spawn(async move {
                nsh_core::element::timer(std::time::Duration::from_millis(300)).await;
                if disclosure_scroll_hold.get_untracked() == generation {
                    disclosure_scroll_hold.set(0);
                }
            });
        }),
    });
    let follow_epoch = Rc::new(std::cell::Cell::new(0_u64));
    let settle_detached = scroll_paging.as_ref().map(|paging| paging.detached);
    let make_tail_settler = |tail: Rc<std::cell::Cell<TailScroll>>,
                             prog: Rc<std::cell::Cell<u32>>,
                             phase: ScrollPhaseState,
                             epoch_cell: Rc<std::cell::Cell<u64>>,
                             src: ReadingSource,
                             owner: Owner| {
        Rc::new(move || {
            let epoch = epoch_cell.get().wrapping_add(1).max(1);
            epoch_cell.set(epoch);
            phase.clear_coasting();
            tail.set(tail.get().request());
            {
                let _guard = ScrollRestoreGuard::enter(prog.clone());
                list_ref.scroll_to_end(false);
            }
            let started = Instant::now();
            let tail = tail.clone();
            let prog = prog.clone();
            let phase = phase.clone();
            let epoch_cell = epoch_cell.clone();
            let src = src.clone();
            owner.run(|| {
                spawn(async move {
                    // A row can grow after its first measured frame (markdown,
                    // images, streaming body). Keep converging on real geometry
                    // while the reader owns the tail instead of giving up after
                    // a fixed short retry window.
                    for _ in 0..8 {
                        let _ = list_ref.measure_scroll_position().await;
                        if epoch_cell.get() != epoch
                            || !active.get_untracked()
                            || source.get_untracked().as_ref() != Some(&src)
                            || !follow.get_untracked()
                            || settle_detached.is_some_and(|detached| detached.get_untracked())
                            || disclosure_scroll_hold.get_untracked() != 0
                            || prepend.get_untracked().is_some()
                            || phase.dragging.get()
                            || phase
                                .last_user_input_at
                                .get()
                                .is_some_and(|at| at > started)
                        {
                            break;
                        }
                        let Some(geometry) = last_geometry.get_untracked() else {
                            break;
                        };
                        let remaining = (geometry.content.height.0 - geometry.viewport.height.0)
                            .max(0.0)
                            - last_offset.get_untracked().y.0;
                        if remaining <= space::XS {
                            at_latest.set(true);
                            break;
                        }
                        phase.clear_coasting();
                        tail.set(tail.get().request());
                        let _guard = ScrollRestoreGuard::enter(prog.clone());
                        list_ref.scroll_to_end(false);
                    }
                });
            });
        })
    };
    let effect_settle = make_tail_settler(
        active_tail.clone(),
        programmatic_scroll.clone(),
        scroll_phase.clone(),
        follow_epoch.clone(),
        active_source.clone(),
        reading_owner,
    );
    let key_settle = make_tail_settler(
        key_auto_tail.clone(),
        programmatic_scroll.clone(),
        scroll_phase.clone(),
        follow_epoch.clone(),
        captured.clone(),
        reading_owner,
    );
    let scroll_settle = make_tail_settler(
        scroll_auto_tail.clone(),
        programmatic_scroll.clone(),
        scroll_phase.clone(),
        follow_epoch.clone(),
        captured.clone(),
        reading_owner,
    );
    let layout_settle = make_tail_settler(
        layout_auto_tail.clone(),
        programmatic_scroll,
        scroll_phase.clone(),
        follow_epoch,
        captured.clone(),
        reading_owner,
    );
    let effect_phase = scroll_phase.clone();
    let effect_detached = scroll_paging.as_ref().map(|paging| paging.detached);
    let last_rows: std::cell::RefCell<Option<Vec<TranscriptRow>>> = std::cell::RefCell::new(None);
    effect(move || {
        let is_active = active.get();
        let is_following = follow.get();
        let _ = follow_request.get();
        // Any row replacement or growth changes transcript extent, including a
        // first assistant body above the live work footer. Keeping the previous
        // immutable rows alive makes this a cheap identity comparison and
        // avoids pointer-reuse aliasing in a hash.
        let mutated = rows.with(|current| {
            let mut previous = last_rows.borrow_mut();
            let changed = previous.as_ref().is_none_or(|old| {
                old.len() != current.len()
                    || old
                        .iter()
                        .zip(current.iter())
                        .any(|(old, new)| !old.same_record(new))
            });
            if changed {
                *previous = Some(current.clone());
            }
            changed
        });
        if mutated {
            effect_phase.mark_row_mutation(Instant::now());
        }
        let is_detached = effect_detached.is_some_and(|detached| detached.get_untracked());
        if is_active
            && source.get_untracked().as_ref() == Some(&active_source)
            && is_following
            && !is_detached
            && disclosure_scroll_hold.get_untracked() == 0
            && prepend.get_untracked().is_none()
            && !rows.with_untracked(Vec::is_empty)
        {
            effect_settle();
        } else {
            active_tail.set(TailScroll::Idle);
        }
    });
    let stream = list(
        move || rows.with(Vec::len),
        move |position| {
            let bound = computed(move || rows.with(|rows| rows.get(position.index()).cloned()));
            // Each cell spans the full scroll viewport width so the scrollbar
            // stays on the pane's right edge while the message column centers
            // inside the reading measure.
            view()
                .w_full()
                .min_w(px(0.0))
                .px(move || px(inset.get()))
                .child(octarium_ui_kit::surface::reading_column().child(each(
                    move || bound.get().into_iter().collect::<Vec<_>>(),
                    |row| row.id,
                    move |row, _| {
                        // A recycled cell position is not message identity:
                        // callbacks and disclosure ownership rebind under RowId.
                        reading.message_row(row, disclosures, RowStyle::Session, copy)
                    },
                )))
        },
    )
    .flex_1()
    .min_h(px(0.0))
    .min_w(px(0.0))
    .scrollbar(true)
    .focusable(true)
    .element_ref(&list_ref)
    .keys(move || rows.with(|rows| rows.iter().map(|row| row.id).collect::<Vec<_>>()))
    .content_padding_top(px(space::LG))
    .row_gap(px(dimension::REPLY_GAP))
    .estimated_item_size(px(180.0))
    // The floating reading controls hang over the end of the stream. A list
    // footer is part of the list's own scroll extent, unlike parent padding,
    // so the last row (including the work footer) can clear the controls.
    .footer(view().h(px(dimension::COMPOSER_ACTION
        + dimension::COMPOSER_WRAP_INSET_TOP
        + space::XS)))
    // Registering `on_load_more_at_start` on an own-viewport virtual list opts
    // into NSH's native top-of-list splice anchoring (`visible_anchor`) even at
    // offset <= 0, eliminating top-edge jumps across prepends and fast scrolls.
    // The callback itself still respects user upward burst intent so mounts and
    // page arrivals never auto-drain a large session.
    .load_more_at_start_threshold(0.75)
    .on_load_more_at_start(move || {
        if active.get_untracked()
            && source.get_untracked().as_ref() == Some(&load_more_source)
            && !spliced_underneath.get_untracked()
            && load_more_burst.borrow().available()
        {
            load_more_prefetch(false);
        }
    });
    let layout_detached = scroll_paging.as_ref().map(|paging| paging.detached);
    let wheel_phase = scroll_phase.clone();
    let key_phase = scroll_phase.clone();
    let key_source = captured.clone();
    let key_navigation = message_navigation.clone();
    let key_detached = scroll_paging.as_ref().map(|paging| paging.detached);
    let on_scroll_phase = scroll_phase.clone();
    let stream = stream
        .on_layout(move |_: &Bounds<Points>| {
            if active.get_untracked()
                && source.get_untracked().as_ref() == Some(&layout_source)
                && follow.get_untracked()
                && !layout_detached.is_some_and(|detached| detached.get_untracked())
                && disclosure_scroll_hold.get_untracked() == 0
                && prepend.get_untracked().is_none()
            {
                layout_settle();
            }
        })
        .on_key_down(move |event: &nsh_core::keyboard::KeyEvent| {
            if event.default_prevented
                || !active.get_untracked()
                || source.get_untracked().as_ref() != Some(&key_source)
            {
                return;
            }
            let modifiers = event.modifiers;
            if modifiers.cmd || modifiers.alt {
                return;
            }
            let upward = if modifiers.ctrl {
                event.key.as_ref() == "Home"
            } else {
                matches!(event.key.as_ref(), "ArrowUp" | "PageUp" | "Home")
                    || (event.key.as_ref() == " " && modifiers.shift)
            };
            let downward = if modifiers.ctrl {
                event.key.as_ref() == "End"
            } else {
                matches!(event.key.as_ref(), "ArrowDown" | "PageDown" | "End")
                    || (event.key.as_ref() == " " && !modifiers.shift)
            };
            if upward {
                key_phase.mark_user_input(Instant::now());
                key_auto_tail.set(TailScroll::Idle);
                navigation.update(|generation| *generation = generation.wrapping_add(1));
                if last_offset.get_untracked().y.0 > space::XS && follow.get_untracked() {
                    set_follow(intents, key_source.clone(), false);
                    if let Some(navigation) = &key_navigation {
                        (navigation.send)(Navigation::Follow(false));
                    }
                }
            } else if downward {
                key_phase.mark_user_input(Instant::now());
                if event.key.as_ref() == "End" {
                    let detached = key_detached.is_some_and(|detached| detached.get_untracked());
                    if !detached {
                        if !follow.get_untracked() {
                            set_follow(intents, key_source.clone(), true);
                            if let Some(navigation) = &key_navigation {
                                (navigation.send)(Navigation::Follow(true));
                            }
                        }
                        key_settle();
                    }
                }
            }
        })
        .on_wheel(move |event: &WheelEvent| {
            if !active.get_untracked() || source.get_untracked().as_ref() != Some(&wheel_source) {
                return;
            }
            let delta = event.delta.xy().1;
            if delta != 0.0 {
                wheel_phase.mark_user_input(Instant::now());
                wheel_auto_tail.set(TailScroll::Idle);
            }
            if delta > 0.0 {
                spliced_underneath.set(false);
                navigation.update(|generation| *generation = generation.wrapping_add(1));
                wheel_direction.set(wheel_direction.get().wrapping_add(1));
                wheel_burst.borrow_mut().reverse();
                {
                    let mut burst = wheel_downward_burst.borrow_mut();
                    burst.observe(std::time::Instant::now());
                    if prepend.get_untracked().is_some() {
                        burst.consume_current();
                    }
                }
            } else if delta < 0.0 {
                if handoff.is_some() || !wheel_restored.get() {
                    navigation.update(|generation| *generation = generation.wrapping_add(1));
                }
                wheel_downward_direction.set(wheel_downward_direction.get().wrapping_add(1));
                wheel_downward_burst.borrow_mut().reverse();
                // Wheel intent is available even when the first movement also
                // changes the list's measured extent. Do not pause an underflow
                // reader that can't actually move unless a page is admitted.
                let can_move_up = last_offset.get_untracked().y.0 > space::XS;
                if can_move_up && follow.get_untracked() {
                    set_follow(intents, wheel_source.clone(), false);
                    if let Some(navigation) = &wheel_navigation {
                        (navigation.send)(Navigation::Follow(false));
                    }
                }
                {
                    let mut burst = wheel_burst.borrow_mut();
                    burst.observe(std::time::Instant::now());
                    if prepend.get_untracked().is_some() {
                        burst.consume_current();
                    }
                }
                // Also works at offset zero when no Scroll callback is emitted.
                // A wheel tick that cannot move a following pane is not a reader
                // demand. Short panes can still fill through the layout path above.
                if at_start.get_untracked() && !follow.get_untracked() {
                    wheel_prefetch(false);
                }
            }
        })
        // This runs on every scroll offset change, so it stays arithmetic and its
        // writes stay cheap: every read is `*_untracked`, and `signal` compares
        // (`nsh_core`'s `Equals::Custom`), so a write of an unchanged value notifies
        // no one. `navigation`'s generation is only ever read untracked, so bumping
        // it per user move re-renders nothing. Keep it that way: a tracked read here
        // would re-render a subtree for every scroll tick.
        .on_scroll(move |event: &nsh_core::element::ScrollEvent| {
            if source.get_untracked().as_ref() != Some(&scroll_source) {
                return;
            }
            let now = Instant::now();
            on_scroll_phase.on_scroll_tick(now);
            let geometry = paging::ScrollGeometry {
                content: event.content_size,
                viewport: event.size,
                zoom_scale: event.zoom_scale,
            };
            let prev_geometry = last_geometry.get_untracked();
            let same_geometry = prev_geometry == Some(geometry);
            last_geometry.set(Some(geometry));
            let old_offset = last_offset.get_untracked();
            last_offset.set(event.offset);
            if !active.get_untracked() {
                if event.size.height.0 > 0.0 {
                    at_start
                        .set(event.offset.y.0 <= (event.size.height.0 * 0.75).max(space::LG * 4.0));
                }
                return;
            }
            let remaining = event.content_size.height.0 - event.size.height.0 - event.offset.y.0;
            let pending = prepend.get_untracked();
            let can_follow = follow.get_untracked()
                && pending.is_none()
                && disclosure_scroll_hold.get_untracked() == 0
                && scroll_programmatic.get() == 0;
            let explicit_user_input = on_scroll_phase.has_recent_user_input(now);
            let tail_was_active = !matches!(scroll_auto_tail.get(), TailScroll::Idle);
            // NSH may report an offset computed from a prior virtual extent.
            // Its correction can arrive with the new extent already in place.
            let (tail, auto_tail_report, retry_tail) = if can_follow {
                let end = (event.content_size.height.0 - event.size.height.0).max(0.0);
                let extent_changed_at_end = prev_geometry.is_some_and(|previous| {
                    let previous_end =
                        (previous.content.height.0 - previous.viewport.height.0).max(0.0);
                    previous_end != end && (previous_end - old_offset.y.0).abs() <= space::XS
                });
                scroll_auto_tail.get().report(
                    end - event.offset.y.0,
                    event.offset.y.0 - old_offset.y.0,
                    extent_changed_at_end,
                    explicit_user_input,
                )
            } else {
                (TailScroll::Idle, false, false)
            };
            scroll_auto_tail.set(tail);
            // Until the accepted revision changes this is still the old list.
            // A fast flick, scrollbar drag or key scroll through unmeasured
            // rows is genuine navigation even while `content_size` adjusts;
            // pure above-viewport `ScrollBy` compensation and bottom clamps
            // are filtered out by `is_user_scroll_move`.
            let before_splice = pending.is_some_and(|page| {
                scroll_paging
                    .as_ref()
                    .and_then(|paging| paging.status.get_untracked())
                    .is_some_and(|status| status.cache_revision == page.fence.cache_revision)
            });
            let user_moved = paging::is_user_scroll_move(
                prev_geometry,
                geometry,
                old_offset.y.0,
                event.offset.y.0,
            ) && !auto_tail_report
                && scroll_programmatic.get() == 0
                && (pending.is_none() || before_splice);
            if user_moved {
                // Invalidate an old top anchor for keyboard/scrollbar
                // navigation, even when the reader later returns to that offset.
                navigation.update(|generation| *generation = generation.wrapping_add(1));
            }
            if user_moved && paging::is_downward_reversal(old_offset.y.0, event.offset.y.0) {
                // Downward movement into positive content offset cancels an
                // automatic upward demand; negative rubber-band rebound does not.
                scroll_direction.set(scroll_direction.get().wrapping_add(1));
                scroll_burst.borrow_mut().reverse();
                scroll_downward_burst
                    .borrow_mut()
                    .observe(std::time::Instant::now());
            }
            // A top approach is demand. Layout, page arrival and background
            // revisions alone must not drain every page of a large session.
            let was_at_start = at_start.get_untracked();
            let now_at_start =
                event.offset.y.0 <= (event.size.height.0 * 0.75).max(space::LG * 4.0);
            at_start.set(now_at_start);
            if user_moved && was_at_start && !now_at_start {
                scroll_burst.borrow_mut().leave_edge();
            }
            if user_moved && event.offset.y.0 < old_offset.y.0 {
                scroll_downward_direction.set(scroll_downward_direction.get().wrapping_add(1));
                scroll_downward_burst.borrow_mut().reverse();
                scroll_burst.borrow_mut().observe(std::time::Instant::now());
            }
            // A revision this reader did not ask for replaced rows under it: the
            // following offset report is NSH re-pinning them, not the reader moving
            // into history.
            let projected = projected_revision.get_untracked();
            let cache_revision_now = scroll_paging
                .as_ref()
                .and_then(|paging| paging.status.get_untracked())
                .map_or(projected, |status| status.cache_revision);
            let revision_changed = cache_revision_now != projected;
            projected_revision.set(cache_revision_now);
            let ours = earlier_demand_admitted.get_untracked();
            if revision_changed {
                earlier_demand_admitted.set(false);
            }
            let replaced_externally = revision_changed && !ours;
            if replaced_externally {
                spliced_underneath.set(true);
            } else if event.offset.y.0 > old_offset.y.0 || !now_at_start {
                // Genuine movement toward newer rows, or a reader far enough from the
                // top that the next approach is their own: the latch has served.
                spliced_underneath.set(false);
            }
            if user_moved
                && !spliced_underneath.get_untracked()
                && let Some(paging) = &scroll_paging
                && paging::should_prefetch(
                    true,
                    old_offset.y.0,
                    event.offset.y.0,
                    event.size.height.0,
                    paging.has_earlier.get_untracked(),
                    paging.status.get_untracked().map(|status| status.load),
                )
            {
                prefetch(false);
            }
            let near_newer = paging::near_newer_edge(remaining, event.size.height.0);
            let detached = scroll_paging
                .as_ref()
                .is_some_and(|paging| paging.detached.get_untracked());
            let was_near_newer = at_newer_edge.get_untracked();
            at_newer_edge.set(near_newer);
            if user_moved && was_near_newer && !near_newer {
                scroll_downward_burst.borrow_mut().leave_edge();
            }
            // Approaching the newer edge is demand only while the window actually
            // holds newer history; the demand itself refuses an empty parked set.
            if user_moved
                && near_newer
                && scroll_programmatic.get() == 0
                && prepend.get_untracked().is_none()
            {
                scroll_newer_demand();
            }
            if scroll_programmatic.get() == 0 {
                // Actual geometry, updated on size-only events too: a fold or a
                // new row can push the tail away without any scroll offset move.
                at_latest.set(remaining <= space::XS);
            }
            if disclosure_scroll_hold.get_untracked() != 0 {
                if user_moved {
                    disclosure_scroll_hold.set(0);
                } else if remaining > space::XS && follow.get_untracked() {
                    set_follow(intents, scroll_source.clone(), false);
                    if let Some(navigation) = &scroll_navigation {
                        (navigation.send)(Navigation::Follow(false));
                    }
                }
            } else if retry_tail
                || (!auto_tail_report
                    && !same_geometry
                    && remaining > space::XS
                    && can_follow
                    && !user_moved
                    && !explicit_user_input)
            {
                // Keep following as the virtual extent is measured or the pane resizes.
                scroll_auto_tail.set(scroll_auto_tail.get().request());
                let _guard = ScrollRestoreGuard::enter(scroll_programmatic.clone());
                list_ref.scroll_to_end(false);
            }
            if old_offset != event.offset {
                let was_following = follow.get_untracked();
                if user_moved {
                    let following = if event.offset.y.0 < old_offset.y.0 {
                        let should_pause = should_pause_follow_on_upward_move(
                            user_moved,
                            explicit_user_input,
                            same_geometry,
                            on_scroll_phase.has_recent_row_mutation(now),
                            tail_was_active,
                            scroll_programmatic.get(),
                            remaining,
                        );
                        if should_pause {
                            was_following && remaining <= space::XS
                        } else {
                            was_following
                        }
                    } else {
                        was_following || (!detached && remaining <= FOLLOW_END_THRESHOLD)
                    };
                    if following != was_following {
                        set_follow(intents, scroll_source.clone(), following);
                        if let Some(navigation) = &scroll_navigation {
                            (navigation.send)(Navigation::Follow(following));
                        }
                    } else if was_following
                        && event.offset.y.0 < old_offset.y.0
                        && remaining > space::XS
                        && !explicit_user_input
                        && !detached
                        && pending.is_none()
                        && disclosure_scroll_hold.get_untracked() == 0
                    {
                        scroll_settle();
                    }
                } else if was_following
                    && event.offset.y.0 < old_offset.y.0
                    && remaining > space::XS
                    && !explicit_user_input
                    && !detached
                    && pending.is_none()
                    && disclosure_scroll_hold.get_untracked() == 0
                {
                    scroll_settle();
                }
                scroll_reporting();
            }
        })
        .on_viewable_items_change({
            let ready = use_context::<ReadingViewportReady>();
            move |event: &nsh_core::element::ViewableItems| {
                if active.get_untracked()
                    && event.viewable.is_some()
                    && let Some(ready) = &ready
                {
                    (ready.0)();
                }
                viewable.set(event.viewable);
                report_viewport();
            }
        })
        .on_scroll_drag_start({
            let phase = scroll_phase.clone();
            move |_: &Point<Points>| {
                drag_auto_tail.set(TailScroll::Idle);
                phase.drag_start();
            }
        })
        .on_scroll_drag_end({
            let phase = scroll_phase.clone();
            // AppKit may wait for OS momentum after the fingers lift; GPUI
            // starts its glide (or reports ScrollEnd) through NSH's shared core.
            move |_: &Point<Points>| phase.drag_end()
        })
        .on_momentum_start({
            let phase = scroll_phase.clone();
            move |_: &Point<Points>| phase.coasting.set(true)
        })
        .on_momentum_end({
            let phase = scroll_phase.clone();
            move |_: &Point<Points>| {
                phase.interrupted();
                if !at_start.get_untracked() {
                    momentum_end_burst.borrow_mut().leave_edge();
                }
                if !at_newer_edge.get_untracked() {
                    momentum_end_downward_burst.borrow_mut().leave_edge();
                }
            }
        })
        .on_scroll_end({
            let phase = scroll_phase;
            move |_: &Point<Points>| {
                phase.interrupted();
                if !at_start.get_untracked() {
                    scroll_end_burst.borrow_mut().leave_edge();
                }
                if !at_newer_edge.get_untracked() {
                    scroll_end_downward_burst.borrow_mut().leave_edge();
                }
            }
        });
    let stream = {
        let stream = stream.follow_end(px(FOLLOW_END_THRESHOLD));
        if initial_following {
            stream.initial_scroll_at_end()
        } else {
            stream
        }
    };
    view()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(stream)
        .child(feedback(PagingFeedback {
            status: feedback_paging.as_ref().map(|paging| paging.status),
            has_earlier: feedback_paging.as_ref().map(|paging| paging.has_earlier),
            detached: feedback_paging.as_ref().map(|paging| paging.detached),
            local_failure: local_failed,
            at_start: at_start.read_only(),
            retry: Rc::new(move || request(true)),
            copy,
        }))
}

/// The composer places this action under its own retained host.
pub fn jump_latest(
    source: Memo<Option<ReadingSource>>,
    rows: Memo<Vec<TranscriptRow>>,
    reading: ReadingState,
    navigation: MessageNavigation,
    detached: Memo<bool>,
    copy: ViewCopy,
) -> impl IntoElement {
    let label = || MessageId::SessionJumpLatest;
    // The composer centers this circular action; the transcript's final
    // inset clears its floating hit region.
    octarium_ui_kit::button::icon_button(
        octarium_ui_kit::button::ButtonTone::ElevatedRound,
        octarium_ui_kit::button::ButtonSize::Dense,
        "arrow-down",
    )
    .style_when(
        move || !detached.get() && (reading.at_latest.get() || rows.get().is_empty()),
        |s| s.hidden(),
    )
    .accessibility_label(move || Some(copy.with(|i18n| i18n.borrow_mut().tr(label(), &[])).into()))
    .on_press(move || {
        let Some(source) = source.get_untracked() else {
            return;
        };
        scroll_to_latest(source, reading, &navigation, detached.get_untracked());
    })
}

/// Resume live follow for an explicit reader action, including sending a message.
pub fn scroll_to_latest(
    source: ReadingSource,
    reading: ReadingState,
    navigation: &MessageNavigation,
    detached: bool,
) {
    // Cancel any in-flight anchor restore or page demand before moving.
    navigation
        .generation
        .update(|epoch| *epoch = epoch.wrapping_add(1));
    navigation
        .local_jump
        .update(|epoch| *epoch = epoch.wrapping_add(1));
    set_follow(reading.intents, source, true);
    if detached {
        (navigation.send)(Navigation::JumpLatest);
    } else {
        // An already connected transcript can follow without dropping pages.
        (navigation.send)(Navigation::Follow(true));
        reading
            .follow_request
            .update(|epoch| *epoch = epoch.wrapping_add(1));
    }
}
