//! Retained transcript rendering, scroll position and saved-history demand.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::message::{
    navigation::{
        MAX_VIEWPORT_ROWS, Navigation, NavigationView, PublishedProjection, ViewportAnchor,
        ViewportSample,
    },
    rows::TranscriptRow,
    style::dimension::{MOBILE_REPLY_GAP, REPLY_GAP},
    view::{Disclosures, Reading, RowStyle, TranscriptScrollAnchor, ViewCopy},
};

use crate::style::{
    dimension::{COMPOSER_MAX, COMPOSER_WRAP_INSET_TOP},
    space::MOBILE_TRANSCRIPT_X,
};
mod paging;
mod preview;
mod scroll;
#[cfg(test)]
mod tests;
pub use preview::captured_reading;
mod state;

use morino_api::{ErrorCode, SessionKey};
use morino_ui_kit::style::{self, dimension, space};
use nsh_core::prelude::*;

pub use self::state::{DORMANT_GRACE, admitted_source, admitted_source_with_dormancy};
use self::{
    scroll::{ScrollCommand, ScrollController, ScrollEnv},
    state::{retire_disclosures, set_follow},
};

fn transcript_column() -> View {
    crate::style::reading_column().style_when(style::is_mobile_layout, |s| {
        s.max_w(px(COMPOSER_MAX)).px(px(MOBILE_TRANSCRIPT_X))
    })
}

type CommandSink = Rc<dyn Fn(&[ScrollCommand])>;

fn finish_scroll(
    controller: &RefCell<ScrollController>,
    env: &ScrollEnv,
    apply: &dyn Fn(&[ScrollCommand]),
) {
    // Applying a command reborrows the controller to guard programmatic scrolling.
    let command = controller.borrow_mut().scroll_end(env);
    if let Some(command) = command {
        apply(&[command]);
    }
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

/// Shared by successive sources in one retained reading column and its jump control.
#[derive(Clone, Copy)]
pub struct ReadingState {
    disclosures: Disclosures,
    namespaces: Stored<HashMap<SessionKey, u64>>,
    intents: Signal<HashMap<ReadingSource, bool>>,
    dormant_anchors: Signal<HashMap<ReadingSource, ViewportAnchor>>,
    at_latest: Signal<bool>,
    follow_request: Signal<u64>,
    list_ref: ElementRef,
}

impl ReadingState {
    pub fn new(transcript_ref: ElementRef) -> Self {
        Self {
            disclosures: signal(HashMap::new()),
            namespaces: stored(HashMap::new()),
            intents: signal(HashMap::new()),
            dormant_anchors: signal(HashMap::new()),
            at_latest: signal(true),
            follow_request: signal(0),
            list_ref: transcript_ref,
        }
    }

    pub fn set_dormant_anchor(self, source: ReadingSource, anchor: ViewportAnchor) {
        untracked(|| {
            self.dormant_anchors.update(|anchors| {
                anchors.insert(source, anchor);
            });
        });
    }

    pub fn clear_dormant_anchor(self, source: &ReadingSource) {
        if self
            .dormant_anchors
            .with_untracked(|anchors| anchors.contains_key(source))
        {
            untracked(|| {
                self.dormant_anchors.update(|anchors| {
                    anchors.remove(source);
                });
            });
        }
    }

    pub fn has_dormant_anchor(self, source: &ReadingSource) -> bool {
        self.dormant_anchors
            .with_untracked(|anchors| anchors.contains_key(source))
    }

    pub fn take_dormant_anchor(self, source: &ReadingSource) -> Option<ViewportAnchor> {
        let mut taken = None;
        if self.has_dormant_anchor(source) {
            self.dormant_anchors.update(|anchors| {
                taken = anchors.remove(source);
            });
        }
        taken
    }

    pub fn retire_disclosures(self, key: &SessionKey, namespace: u64, rows: &[TranscriptRow]) {
        // A temporarily empty projection is not proof of source retirement.
        if rows.is_empty() {
            return;
        }
        let previous = self.namespaces.with(|known| known.get(key).copied());
        if previous != Some(namespace) {
            self.namespaces.with(|known| {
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
pub struct ReadingViewportReady(pub Rc<dyn Fn()>);

pub struct TranscriptContext {
    pub source: Memo<Option<ReadingSource>>,
    pub rows: Memo<Arc<Vec<TranscriptRow>>>,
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
    let reading_state = reading;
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
    let reading = Reading::from_arc(rows);
    let last_geometry = signal(None::<paging::ScrollGeometry>);
    let viewable = signal(None::<(usize, usize)>);
    let at_start = signal(true);
    let page_watch = signal(0_u64);
    let window_feedback = signal(0_u64);
    let initial_cache_revision = paging
        .as_ref()
        .and_then(|paging| paging.status.get_untracked())
        .map_or(0, |status| status.cache_revision);
    let controller = Rc::new(RefCell::new(ScrollController::new(initial_cache_revision)));
    let reading_owner = Owner::current();

    if let Some(saved) = message_navigation
        .as_ref()
        .and_then(|navigation| navigation.state.get_untracked())
    {
        set_follow(intents, captured.clone(), saved.following);
    }
    // New sources follow initially; returning to a paused source never silently
    // resumes. These are intents only, not a claim of restored reading geometry.
    let follow_source = captured.clone();
    let follow = computed(move || {
        intents.with(|states| states.get(&follow_source).copied().unwrap_or(true))
    });

    let env_for: Rc<dyn Fn(Instant) -> ScrollEnv> = {
        let paging = paging.clone();
        Rc::new(move |now| {
            let status = paging
                .as_ref()
                .and_then(|paging| paging.status.get_untracked());
            ScrollEnv {
                now,
                active: active.get_untracked(),
                following: follow.get_untracked(),
                detached: paging
                    .as_ref()
                    .is_some_and(|paging| paging.detached.get_untracked()),
                has_earlier: paging
                    .as_ref()
                    .is_some_and(|paging| paging.has_earlier.get_untracked()),
                has_newer: paging
                    .as_ref()
                    .is_some_and(|paging| paging.has_newer.get_untracked()),
                load: status.map(|status| status.load),
                cache_revision: status.map(|status| status.cache_revision),
            }
        })
    };

    let apply_commands: CommandSink = {
        let controller = controller.clone();
        Rc::new(move |commands| {
            if commands.is_empty() {
                return;
            }
            let _guard = controller.borrow().enter_programmatic();
            for command in commands {
                match command {
                    ScrollCommand::ToEnd => list_ref.scroll_to_end(false),
                    ScrollCommand::ToIndex { index, intra } => {
                        list_ref.scroll_to_index(
                            *index as u32,
                            percentage(0.0),
                            px(-*intra),
                            false,
                        );
                    }
                }
            }
        })
    };
    let apply_follow: Rc<dyn Fn(bool)> = {
        let navigation = message_navigation.clone();
        let source = captured.clone();
        Rc::new(move |following| {
            set_follow(intents, source.clone(), following);
            if following {
                reading_state.clear_dormant_anchor(&source);
            }
            if let Some(navigation) = &navigation {
                (navigation.send)(Navigation::Follow(following));
            }
        })
    };

    let navigation = message_navigation
        .as_ref()
        .map_or_else(|| signal(0_u64), |navigation| navigation.generation);
    let local_jump = message_navigation
        .as_ref()
        .map_or_else(|| signal(0_u64), |navigation| navigation.local_jump);
    let restored = Rc::new(Cell::new(false));
    let latest_revision = Rc::new(Cell::new(
        message_navigation
            .as_ref()
            .and_then(|navigation| navigation.state.get_untracked())
            .map_or(0, |state| state.latest_revision),
    ));
    let restoring_position = Rc::new(Cell::new(false));
    let restore_attempt = signal(0_u64);

    // Report a logical row + intra-row offset, never a historical pixel offset.
    // Coalesce wheel/layout bursts and reject asynchronous results after a newer
    // navigation, source switch or JumpLatest.
    let reporting = Rc::new(Cell::new(false));
    let report_navigation = message_navigation.clone();
    let report_source = captured.clone();
    let report_controller = controller.clone();
    let report_viewport = Rc::new(move || {
        if !active.get_untracked() || report_navigation.is_none() || reporting.replace(true) {
            return;
        }
        let reporting = reporting.clone();
        let report_navigation = report_navigation.clone();
        let report_source = report_source.clone();
        let report_controller = report_controller.clone();
        reading_owner.run(|| {
            spawn(async move {
                loop {
                    nsh_core::element::timer(Duration::from_millis(100)).await;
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
                    let before = last_geometry.get_untracked();
                    let current_keys = rows
                        .with_untracked(|rows| rows.iter().map(|row| row.id).collect::<Vec<_>>());
                    let measured_at = Instant::now();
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
                        || last_geometry.get_untracked() != before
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
                    let scroll_y = report_controller.borrow().offset().y.0;
                    let anchor = rows.with_untracked(|rows| {
                        paging::edge_anchor_at(
                            rows,
                            position.index as usize,
                            position.offset.0,
                            scroll_y,
                        )
                    });
                    report_controller
                        .borrow_mut()
                        .observe_anchor(anchor, Instant::now());
                    if following {
                        reading_state.clear_dormant_anchor(&report_source);
                    } else {
                        reading_state.set_dormant_anchor(
                            report_source.clone(),
                            ViewportAnchor {
                                row,
                                intra: position.offset.0,
                            },
                        );
                    }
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

    // Fallback: if a scrolled reading becomes inactive before the debounced
    // viewport report settles, capture the top visible row id while alive.
    {
        let fallback_source = captured.clone();
        let was_active = Cell::new(active.get_untracked());
        effect(move || {
            let now_active = active.get();
            if was_active.replace(now_active) && !now_active {
                if follow.get_untracked() {
                    reading_state.clear_dormant_anchor(&fallback_source);
                } else if !reading_state.has_dormant_anchor(&fallback_source)
                    && let Some((start, _)) = viewable.get_untracked()
                    && let Some(row) = rows.with_untracked(|rows| rows.get(start).map(|r| r.id))
                {
                    reading_state.set_dormant_anchor(
                        fallback_source.clone(),
                        ViewportAnchor { row, intra: 0.0 },
                    );
                }
            }
        });
    }

    let demand_source = captured.clone();
    let demand_paging = paging.clone();
    let demand_controller = controller.clone();
    let admit_earlier: Rc<dyn Fn(bool, bool)> = {
        let underflow_restored = restored.clone();
        let underflow_navigation = message_navigation.clone();
        let underflow_controller = demand_controller.clone();
        let underflow_source = demand_source.clone();
        let underflow_paging = demand_paging.clone();
        Rc::new(move |explicit_retry, underflow_fill| {
            if !active.get_untracked() || underflow_controller.borrow().pending_page_present() {
                return;
            }
            if underflow_fill {
                if !autofill_underflow || underflow_controller.borrow().underflow_exhausted() {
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
            let Some(measurement) = underflow_controller.borrow().begin_measurement() else {
                return;
            };
            let Some(paging) = underflow_paging.clone() else {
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
            if !explicit_retry
                && !underflow_fill
                && !underflow_controller.borrow().earlier_burst_available()
            {
                return;
            }
            // Everything one demand is fenced by is snapshotted here, before the
            // measurement awaits: the published JumpLatest epoch, the local one the
            // jump button advances synchronously, the dispatch generation the
            // command must carry, and the cache revision the measurement names.
            let admission = paging::DemandFence {
                jump_epoch: underflow_navigation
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
                direction_revision: underflow_controller.borrow().direction_revision(),
            };
            let scope = paging::FailureScope {
                request: admission.request,
                cache_revision: admission.cache_revision,
                reader_revision: admission.reader_revision,
                jump_epoch: admission.jump_epoch,
                local_jump_epoch: admission.local_jump_epoch,
            };
            if underflow_controller
                .borrow()
                .locally_failed(scope, explicit_retry)
            {
                return;
            }
            let id = underflow_controller.borrow_mut().next_page_id();
            let retrying_failure = paging
                .status
                .get_untracked()
                .is_some_and(|status| matches!(status.load, HistoryLoad::Failed(_)));
            let commit: Rc<dyn Fn()> = {
                let controller = underflow_controller.clone();
                let source = underflow_source.clone();
                let page_watch = page_watch;
                let window_feedback = window_feedback;
                Rc::new(move || {
                    let current_y = controller.borrow().offset().y.0;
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
                    let following_now = follow.get_untracked();
                    {
                        let mut controller = controller.borrow_mut();
                        if !following_now && let Some(anchor) = anchor.or(first_row) {
                            controller.hold_anchor(anchor);
                        }
                        controller.set_pending_page(paging::Prepend {
                            id,
                            direction: paging::PageDirection::Earlier,
                            fence: admission,
                            anchor,
                            first_row,
                            retrying_failure,
                        });
                        if underflow_fill {
                            controller.note_underflow_fill();
                        }
                        controller.clear_local_failure();
                    }
                    if !underflow_fill {
                        untracked(|| {
                            navigation.update(|generation| {
                                *generation = generation.wrapping_add(1);
                            });
                        });
                        set_follow(intents, source.clone(), false);
                        controller.borrow_mut().consume_earlier_burst();
                    }
                    untracked(|| {
                        page_watch.update(|value| *value = value.wrapping_add(1));
                        window_feedback.update(|value| *value = value.wrapping_add(1));
                    });
                })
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
                        let retry_controller = underflow_controller.clone();
                        let retry_paging = underflow_paging.clone();
                        let retry_watch = page_watch;
                        reading_owner.run(|| {
                            spawn(async move {
                                nsh_core::element::timer(Duration::from_millis(500)).await;
                                let still_pending = retry_controller
                                    .borrow()
                                    .pending_page()
                                    .is_some_and(|page| page.id == id);
                                if still_pending {
                                    let loading = retry_paging
                                        .as_ref()
                                        .and_then(|paging| paging.status.get_untracked())
                                        .is_some_and(|status| status.load.is_loading());
                                    if !loading {
                                        retry_controller.borrow_mut().clear_pending_page();
                                        retry_watch.update(|value| *value = value.wrapping_add(1));
                                    }
                                }
                            })
                        });
                    }
                    return;
                }
                Err(code) if paging::may_retry_admission(0, code) => {}
                Err(_) => {
                    underflow_controller.borrow_mut().set_local_failure(scope);
                    untracked(|| window_feedback.update(|value| *value = value.wrapping_add(1)));
                    return;
                }
            }
            let retry_navigation = underflow_navigation.clone();
            let retry_source = underflow_source.clone();
            let retry_controller = underflow_controller.clone();
            let retry_paging = underflow_paging.clone();
            let retry_commit = commit.clone();
            let retry_feedback = window_feedback;
            // One admission retry for a momentarily full local mailbox.
            reading_owner.run(|| {
                spawn(async move {
                    let _measurement = measurement;
                    nsh_core::element::timer(Duration::from_millis(50)).await;
                    if !active.get_untracked() {
                        return;
                    }
                    let status = retry_paging
                        .as_ref()
                        .and_then(|paging| paging.status.get_untracked());
                    let current = paging::DemandFence {
                        jump_epoch: retry_navigation
                            .as_ref()
                            .and_then(|navigation| navigation.state.get_untracked())
                            .map_or(0, |state| state.latest_revision),
                        local_jump_epoch: local_jump.get_untracked(),
                        request: retry_paging
                            .as_ref()
                            .map_or(0, |paging| paging.request_generation.get_untracked()),
                        cache_revision: status.as_ref().map_or(0, |status| status.cache_revision),
                        reader_revision: status.as_ref().map(|status| status.reader_revision),
                        direction_revision: retry_controller.borrow().direction_revision(),
                    };
                    if !paging::demand_accepted(
                        admission,
                        current,
                        source.get_untracked().as_ref() == Some(&retry_source),
                        explicit_retry || underflow_fill,
                        retry_controller.borrow().at_start(),
                        retry_paging
                            .as_ref()
                            .is_some_and(|paging| paging.has_earlier.get_untracked()),
                        status.map(|status| status.load),
                    ) {
                        return;
                    }
                    let Some(paging) = retry_paging else {
                        return;
                    };
                    match (paging.request)(admission.request, trigger, HistoryDirection::Earlier) {
                        Ok(()) => retry_commit(),
                        Err(_) => {
                            retry_controller.borrow_mut().set_local_failure(scope);
                            retry_feedback.update(|value| *value = value.wrapping_add(1));
                        }
                    }
                })
            });
        })
    };
    let request: Rc<dyn Fn(bool)> = {
        let admit = admit_earlier.clone();
        Rc::new(move |explicit_retry| admit(explicit_retry, false))
    };
    let underflow_prefetch: Rc<dyn Fn()> = {
        let admit = admit_earlier;
        Rc::new(move || admit(false, true))
    };

    let scroll_downward_prefetch: Rc<dyn Fn()> = {
        let node_paging = paging.clone();
        let node_source = captured.clone();
        let node_controller = controller.clone();
        Rc::new(move || {
            if !active.get_untracked() || node_controller.borrow().pending_page_present() {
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
            if !node_controller.borrow().downward_burst_available() {
                return;
            }
            let generation = paging.request_generation.get_untracked();
            if (paging.request)(generation, HistoryTrigger::Reader, HistoryDirection::Newer).is_ok()
            {
                node_controller.borrow_mut().consume_downward_burst();
            }
        })
    };

    // Restore saved navigation state or handoff anchor once per source.
    let saved_navigation = message_navigation.clone();
    let saved_paging = paging.clone();
    let saved_source = captured.clone();
    let saved_restored = restored.clone();
    let restoring = restoring_position.clone();
    let saved_controller = controller.clone();
    let saved_env = env_for.clone();
    let saved_commands = apply_commands.clone();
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
        if (!jump && saved_restored.get()) || restoring.replace(true) {
            return;
        }
        let source_id = saved_source.clone();
        if jump {
            saved_controller.borrow_mut().clear_pending_page();
            saved_controller.borrow_mut().cancel_tail();
            set_follow(intents, source_id.clone(), true);
        }
        let generation = navigation.get_untracked();
        let restoring = restoring.clone();
        let restored = saved_restored.clone();
        let latest_revision = latest_revision.clone();
        let saved_navigation = saved_navigation.clone();
        let saved_paging = saved_paging.clone();
        let saved_controller = saved_controller.clone();
        let saved_env = saved_env.clone();
        let saved_commands = saved_commands.clone();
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
                if saved_controller.borrow().pending_page_present() {
                    // The cache-revision effect owns this splice; its measured
                    // edge anchor is newer than the debounced navigation report.
                    if !jump {
                        latest_revision.set(saved.latest_revision);
                        restored.set(true);
                    }
                } else if !jump
                    && !saved.following
                    && let Some(anchor) = handoff
                    && let Some(index) =
                        rows.with_untracked(|rows| rows.iter().position(|row| row.id == anchor.row))
                {
                    set_follow(intents, source_id.clone(), false);
                    restoring.set(true);
                    latest_revision.set(saved.latest_revision);
                    restored.set(true);
                    let target = rows.with_untracked(|rows| {
                        paging::edge_anchor_at(rows, index, anchor.intra, 0.0)
                    });
                    if let Some(target) = target {
                        let gesture = saved_controller.borrow().gesture();
                        let command = saved_controller.borrow_mut().request_anchor_command(
                            target,
                            index,
                            Instant::now(),
                        );
                        saved_commands(&[command]);
                        settle_anchor(
                            list_ref,
                            saved_controller.clone(),
                            rows,
                            active,
                            follow,
                            source,
                            source_id.clone(),
                            navigation,
                            generation,
                            gesture,
                            target,
                        )
                        .await;
                    }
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
                    latest_revision.set(saved.latest_revision);
                    restored.set(true);
                    let target = rows.with_untracked(|rows| {
                        paging::edge_anchor_at(rows, index, anchor.intra, 0.0)
                    });
                    if let Some(target) = target {
                        let gesture = saved_controller.borrow().gesture();
                        let command = saved_controller.borrow_mut().request_anchor_command(
                            target,
                            index,
                            Instant::now(),
                        );
                        saved_commands(&[command]);
                        settle_anchor(
                            list_ref,
                            saved_controller.clone(),
                            rows,
                            active,
                            follow,
                            source,
                            source_id.clone(),
                            navigation,
                            generation,
                            gesture,
                            target,
                        )
                        .await;
                    }
                } else {
                    latest_revision.set(saved.latest_revision);
                    restored.set(true);
                    set_follow(intents, source_id.clone(), true);
                    if !jump
                        && !saved.following
                        && let Some(navigation) = saved_navigation
                    {
                        if saved_paging
                            .as_ref()
                            .is_some_and(|paging| paging.detached.get_untracked())
                        {
                            navigation
                                .local_jump
                                .update(|epoch| *epoch = epoch.wrapping_add(1));
                            (navigation.send)(Navigation::JumpLatest);
                            return;
                        }
                        (navigation.send)(Navigation::Follow(true));
                    }
                    let env = saved_env(Instant::now());
                    let command = saved_controller.borrow_mut().request_latest(&env);
                    if let Some(command) = command {
                        saved_commands(&[command]);
                    }
                    let _ = list_ref.measure_scroll_position().await;
                    // Materializing the last rows can change the virtual extent
                    // while the programmatic scroll guard is active.
                    if active.get_untracked()
                        && source.get_untracked().as_ref() == Some(&source_id)
                        && navigation.get_untracked() == generation
                    {
                        let env = saved_env(Instant::now());
                        let command = saved_controller.borrow_mut().request_tail(&env, false);
                        if let Some(command) = command {
                            saved_commands(&[command]);
                        }
                    }
                }
            })
        });
    });

    // Page arrival: the window owner owns the page fence; this effect only
    // waits for its revision to land, then verifies the reader's anchor once.
    let saw_loading = Rc::new(Cell::new(None::<u64>));
    let restoring_prepend = RefCell::new(None::<u64>);
    let page_paging = paging.clone();
    let page_navigation = message_navigation.clone();
    let page_source = captured.clone();
    let page_controller = controller.clone();
    let page_commands = apply_commands.clone();
    let page_env = env_for.clone();
    let page_watch_signal = page_watch;
    let window_feedback_signal = window_feedback;
    effect(move || {
        let _ = page_watch_signal.get();
        let _ = rows.with(|rows| rows.len());
        let Some(page) = page_controller.borrow().pending_page() else {
            return;
        };
        let Some(paging) = &page_paging else {
            return;
        };
        let status = paging.status.get();
        if !active.get()
            || source.get().as_ref() != Some(&page_source)
            || paging.request_generation.get() != page.fence.request
            || page_navigation
                .as_ref()
                .map_or(0, |nav| nav.local_jump.get())
                != page.fence.local_jump_epoch
            || page_navigation
                .as_ref()
                .and_then(|nav| nav.state.get())
                .map_or(0, |state| state.latest_revision)
                != page.fence.jump_epoch
            || status.as_ref().map(|status| status.reader_revision) != page.fence.reader_revision
        {
            page_controller.borrow_mut().clear_pending_page();
            reading_owner.run(|| {
                spawn(async move {
                    page_watch_signal.update(|value| *value = value.wrapping_add(1));
                });
            });
            return;
        }
        if status.is_some_and(|status| status.load.is_loading()) {
            saw_loading.set(Some(page.id));
            return;
        }
        let revision = status.as_ref().map_or(0, |status| status.cache_revision);
        let has_direction = match page.direction {
            paging::PageDirection::Earlier => paging.has_earlier.get(),
            paging::PageDirection::Newer => paging.has_newer.get(),
        };
        if revision == page.fence.cache_revision {
            if saw_loading.get() == Some(page.id)
                || !has_direction
                || (status.is_some_and(|status| matches!(status.load, HistoryLoad::Failed(_)))
                    && !page.retrying_failure)
            {
                page_controller.borrow_mut().clear_pending_page();
                reading_owner.run(|| {
                    spawn(async move {
                        page_watch_signal.update(|value| *value = value.wrapping_add(1));
                    });
                });
            }
            return;
        }
        if restoring_prepend.replace(Some(page.id)) == Some(page.id) {
            return;
        }
        let arrival_y = page
            .first_row
            .map(|first| first.scroll_y)
            .unwrap_or_else(|| page_controller.borrow().offset().y.0);
        let gesture = page_controller.borrow().gesture();
        let nav_gen = navigation.get_untracked();
        let page_controller = page_controller.clone();
        let page_source = page_source.clone();
        let page_commands = page_commands.clone();
        let page_env = page_env.clone();
        let page_watch = page_watch_signal;
        let window_feedback = window_feedback_signal;
        reading_owner.run(|| {
            spawn(async move {
                let post = {
                    let _guard = page_controller.borrow().enter_programmatic();
                    list_ref.measure_scroll_position().await
                };
                if page_controller
                    .borrow()
                    .pending_page()
                    .is_none_or(|current| current.id != page.id)
                {
                    return;
                }
                let same_position = || {
                    active.get_untracked()
                        && source.get_untracked().as_ref() == Some(&page_source)
                        && !follow.get_untracked()
                        && local_jump.get_untracked() == page.fence.local_jump_epoch
                        && navigation.get_untracked() == nav_gen
                        && page_controller.borrow().gesture() == gesture
                };
                let may_correct = same_position()
                    && !page_controller.borrow().is_coasting()
                    && !page_controller.borrow().is_dragging();
                if page.direction == paging::PageDirection::Earlier && same_position() {
                    let at_top = paging::at_top_edge(arrival_y);
                    let anchor = if at_top { page.first_row } else { page.anchor };
                    if let Some(anchor) = anchor
                        && let Some(target_index) =
                            rows.with_untracked(|rows| paging::resolve_anchor_index(rows, anchor))
                    {
                        let current_anchor = page_controller.borrow().anchor();
                        let target_intra = if at_top {
                            paging::top_edge_intra(arrival_y)
                        } else {
                            current_anchor
                                .filter(|current| current.row == anchor.row)
                                .map_or(anchor.intra, |current| current.intra)
                        };
                        let measured =
                            post.map(|position| (position.index as usize, position.offset.0));
                        let command = page_controller.borrow_mut().page_anchor_command(
                            paging::PageDirection::Earlier,
                            follow.get_untracked(),
                            at_top,
                            target_index,
                            target_intra,
                            false,
                            measured,
                            may_correct,
                        );
                        if let Some(command) = command {
                            page_controller
                                .borrow_mut()
                                .anchor_command_issued(Instant::now());
                            page_commands(&[command]);
                        }
                    }
                }
                if page.direction == paging::PageDirection::Newer
                    && same_position()
                    && let Some(anchor) = page.anchor
                    && let Some(target_index) =
                        rows.with_untracked(|rows| paging::resolve_anchor_index(rows, anchor))
                {
                    let replaced_id = rows.with_untracked(|rows| {
                        rows.get(target_index)
                            .is_none_or(|row| row.id != anchor.row)
                    });
                    let measured =
                        post.map(|position| (position.index as usize, position.offset.0));
                    let current_anchor = page_controller.borrow().anchor();
                    let target_intra = current_anchor
                        .filter(|current| current.row == anchor.row)
                        .map_or(anchor.intra, |current| current.intra);
                    let command = page_controller.borrow_mut().page_anchor_command(
                        paging::PageDirection::Newer,
                        follow.get_untracked(),
                        false,
                        target_index,
                        target_intra,
                        replaced_id,
                        measured,
                        may_correct,
                    );
                    if let Some(command) = command {
                        page_controller
                            .borrow_mut()
                            .anchor_command_issued(Instant::now());
                        page_commands(&[command]);
                    }
                }
                if page_controller
                    .borrow()
                    .pending_page()
                    .is_some_and(|current| current.id == page.id)
                {
                    let coasting = page_controller.borrow().is_coasting();
                    page_controller.borrow_mut().settle_after_page(coasting);
                    page_watch.update(|value| *value = value.wrapping_add(1));
                    window_feedback.update(|value| *value = value.wrapping_add(1));
                    if follow.get_untracked() {
                        let env = page_env(Instant::now());
                        let command = page_controller.borrow_mut().request_tail(&env, false);
                        if let Some(command) = command {
                            page_controller
                                .borrow_mut()
                                .anchor_command_issued(Instant::now());
                            page_commands(&[command]);
                        }
                    }
                }
            })
        });
    });

    // Protect the reader's logical position on any prepend of older rows that
    // did not come through an admitted page (background reload/retry). NSH owns
    // the deep-scroll anchor; we only repair the top-edge pin where the project
    // offset convention is explicit.
    let prev_first_row = RefCell::new(None::<paging::EdgeAnchor>);
    let prepend_controller = controller.clone();
    let prepend_source = captured.clone();
    let prepend_commands = apply_commands.clone();
    let prepend_navigation = message_navigation.clone();
    let prepend_restored = restored.clone();
    effect(move || {
        let current_y = prepend_controller.borrow().offset().y.0;
        let (first_now, shifted_to) = rows.with(|rows| {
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
        let has_pending_bookmark = !prepend_restored.get()
            && prepend_navigation
                .as_ref()
                .and_then(|nav| nav.state.get_untracked())
                .is_some_and(|state| state.anchor.is_some());
        if !active.get_untracked()
            || source.get_untracked().as_ref() != Some(&prepend_source)
            || follow.get_untracked()
            || prepend_controller.borrow().pending_page_present()
            || has_pending_bookmark
        {
            return;
        }
        let arrival_y = previous_first.scroll_y;
        if !paging::at_top_edge(arrival_y) {
            return;
        }
        let gesture = prepend_controller.borrow().gesture();
        let nav_gen = navigation.get_untracked();
        let jump_epoch = local_jump.get_untracked();
        let prepend_controller = prepend_controller.clone();
        let prepend_source = prepend_source.clone();
        let prepend_commands = prepend_commands.clone();
        reading_owner.run(|| {
            spawn(async move {
                let post = {
                    let _guard = prepend_controller.borrow().enter_programmatic();
                    list_ref.measure_scroll_position().await
                };
                let still_valid = || {
                    active.get_untracked()
                        && source.get_untracked().as_ref() == Some(&prepend_source)
                        && !follow.get_untracked()
                        && !prepend_controller.borrow().pending_page_present()
                        && local_jump.get_untracked() == jump_epoch
                        && navigation.get_untracked() == nav_gen
                        && prepend_controller.borrow().gesture() == gesture
                        && !prepend_controller.borrow().is_dragging()
                        && !prepend_controller.borrow().is_coasting()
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
                let expected_intra = paging::top_edge_intra(arrival_y);
                if let Some(target) = rows.with_untracked(|rows| {
                    paging::edge_anchor_at(rows, index, expected_intra, arrival_y)
                }) {
                    prepend_controller.borrow_mut().hold_anchor(target);
                }
                let measured = post.map(|position| (position.index as usize, position.offset.0));
                let command = prepend_controller.borrow_mut().page_anchor_command(
                    paging::PageDirection::Earlier,
                    false,
                    true,
                    index,
                    expected_intra,
                    false,
                    measured,
                    true,
                );
                if let Some(command) = command {
                    prepend_controller
                        .borrow_mut()
                        .anchor_command_issued(Instant::now());
                    prepend_commands(&[command]);
                    let _ = list_ref.measure_scroll_position().await;
                    prepend_controller.borrow_mut().reset_anchor_attempts();
                }
            })
        });
    });

    // Row mutations mark layout activity and request at most one tail pin while
    // following. A follow request from composer/jump resets the anchor first.
    let last_rows: RefCell<Option<Arc<Vec<TranscriptRow>>>> = RefCell::new(None);
    let last_follow_request = Cell::new(follow_request.get_untracked());
    let mutation_controller = controller.clone();
    let mutation_env = env_for.clone();
    let mutation_commands = apply_commands.clone();
    let mutation_source = captured.clone();
    let tail_scheduled = Rc::new(Cell::new(false));
    let tail_dirty = Rc::new(Cell::new(false));
    let schedule_tail = {
        let scheduled = tail_scheduled.clone();
        let dirty = tail_dirty.clone();
        let controller = controller.clone();
        let env_for = env_for.clone();
        let commands = apply_commands.clone();
        let expected_source = captured.clone();
        let owner = reading_owner;
        Rc::new(move || {
            dirty.set(true);
            if scheduled.replace(true) {
                return;
            }
            let scheduled = scheduled.clone();
            let dirty = dirty.clone();
            let controller = controller.clone();
            let env_for = env_for.clone();
            let commands = commands.clone();
            let expected_source = expected_source.clone();
            owner.run(|| {
                spawn(async move {
                    // Let the list layout and measure the new rows before
                    // pinning the tail. Scrolling to an unmeasured row's
                    // estimate first overshoots and is clamped back upward
                    // when its real, shorter height lands.
                    nsh_core::element::next_frame().await;
                    scheduled.set(false);
                    if !dirty.replace(false) {
                        return;
                    }
                    if !active.get_untracked()
                        || source.get_untracked().as_ref() != Some(&expected_source)
                        || !follow.get_untracked()
                    {
                        return;
                    }
                    let env = env_for(Instant::now());
                    let command = controller.borrow_mut().on_rows_mutated(&env, true);
                    if let Some(command) = command {
                        commands(&[command]);
                    }
                });
            });
        })
    };
    effect(move || {
        let is_active = active.get();
        let is_following = follow.get();
        let request_now = follow_request.get();
        let source_now = source.get();
        // Any row replacement or growth changes transcript extent, including a
        // first assistant body above the live work footer. Keeping the previous
        // immutable rows Arc avoids copying the Vec while still comparing row identity.
        let mutated = rows.with(|current| {
            let mut previous = last_rows.borrow_mut();
            let changed = previous.as_ref().is_none_or(|old| {
                !Arc::ptr_eq(old, current)
                    && (old.len() != current.len()
                        || old
                            .iter()
                            .zip(current.iter())
                            .any(|(old, new)| !old.same_record(new)))
            });
            if changed {
                *previous = Some(Arc::clone(current));
            }
            changed
        });
        let now = Instant::now();
        let request_changed = request_now != last_follow_request.replace(request_now);
        let active_following =
            is_active && source_now.as_ref() == Some(&mutation_source) && is_following;
        if !active_following {
            return;
        }
        let env = mutation_env(now);
        if request_changed {
            let command = mutation_controller.borrow_mut().request_latest(&env);
            if let Some(command) = command {
                mutation_commands(&[command]);
            }
            return;
        }
        // Resuming follow at the bottom needs no second pin. On reactivation
        // on_layout still repairs a measured gap, even without a row update.
        if mutated {
            schedule_tail();
            return;
        }
        let command = mutation_controller.borrow_mut().on_layout(&env);
        if let Some(command) = command {
            mutation_commands(&[command]);
        }
    });

    let underflow_paging = paging.clone();
    if autofill_underflow && let Some(paging) = &underflow_paging {
        let has_earlier = paging.has_earlier;
        let status = paging.status;
        let fill = underflow_prefetch.clone();
        effect(move || {
            let _ = page_watch.get();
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

    let failure_paging = paging.clone();
    let failure_navigation = message_navigation.clone();
    let failure_controller = controller.clone();
    let local_failed = computed(move || {
        let _ = window_feedback.get();
        let Some(stored) = failure_controller.borrow().local_failure() else {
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

    let anchor_list_ref = list_ref;
    let disclosure_scroll_controller = controller.clone();
    let disclosure_scroll_list = list_ref;
    let disclosure_tail_controller = controller.clone();
    let disclosure_tail_env = env_for.clone();
    let disclosure_surplus_controller = controller.clone();
    let disclosure_open_controller = controller.clone();
    provide_context(TranscriptScrollAnchor {
        list_ref: anchor_list_ref,
        scroll_by: Rc::new(move |delta| {
            let actual = disclosure_scroll_controller.borrow().offset().y.0;
            let target = disclosure_scroll_controller
                .borrow_mut()
                .reveal_scroll_target(actual, delta);
            disclosure_scroll_list.scroll_to_offset(px(target), false);
        }),
        scroll_to_end: Rc::new(move || {
            let env = disclosure_tail_env(Instant::now());
            let command = disclosure_tail_controller
                .borrow_mut()
                .request_disclosure_tail(&env);
            if matches!(command, Some(ScrollCommand::ToEnd)) {
                let _guard = disclosure_tail_controller.borrow().enter_programmatic();
                anchor_list_ref.scroll_to_end(false);
            }
        }),
        at_bottom_with_surplus: Rc::new(move || {
            let (offset_y, geometry) = {
                let controller = disclosure_surplus_controller.borrow();
                (controller.offset().y.0, controller.geometry())
            };
            if offset_y <= space::XS {
                return false;
            }
            if at_latest.get_untracked() {
                return true;
            }
            geometry.is_some_and(|geometry| {
                geometry.content.height.0 - geometry.viewport.height.0 - offset_y <= space::MD
            })
        }),
        on_disclosure_opened: Rc::new(move || {
            let generation = disclosure_open_controller
                .borrow_mut()
                .begin_disclosure_open(Instant::now());
            let controller = disclosure_open_controller.clone();
            reading_owner.run(|| {
                spawn(async move {
                    nsh_core::element::timer(Duration::from_millis(300)).await;
                    controller
                        .borrow_mut()
                        .expire_disclosure_hold(generation, Instant::now());
                })
            });
        }),
    });

    let wheel_prefetch = request.clone();
    let load_more_prefetch = request.clone();
    let load_more_source = captured.clone();
    let load_more_controller = controller.clone();
    let wheel_source = captured.clone();
    let wheel_controller = controller.clone();
    let wheel_env = env_for.clone();
    let wheel_navigation = navigation;
    let wheel_apply_follow = apply_follow.clone();
    let key_controller = controller.clone();
    let key_env = env_for.clone();
    let key_source = captured.clone();
    let key_navigation = navigation;
    let key_apply_follow = apply_follow.clone();
    let key_commands = apply_commands.clone();
    let scroll_source = captured.clone();
    let scroll_controller = controller.clone();
    let scroll_env = env_for.clone();
    let scroll_navigation = navigation;
    let scroll_apply_follow = apply_follow.clone();
    let scroll_commands = apply_commands.clone();
    let scroll_prefetch = request.clone();
    let scroll_newer_demand = scroll_downward_prefetch.clone();
    let scroll_reporting = report_viewport.clone();
    let layout_source = captured.clone();
    let layout_controller = controller.clone();
    let layout_env = env_for.clone();
    let layout_commands = apply_commands.clone();
    let drag_controller = controller.clone();
    let drag_end_controller = controller.clone();
    let momentum_start_controller = controller.clone();
    let momentum_end_controller = controller.clone();
    let scroll_end_controller = controller.clone();
    let scroll_end_env = env_for.clone();
    let scroll_end_commands = apply_commands.clone();
    let layout_geometry = last_geometry;
    let initial_following = follow.get_untracked();
    let wheel_restored = restored.clone();

    let stream = list(
        move || rows.with(|rows| rows.len()),
        move |position| {
            let bound = computed(move || rows.with(|rows| rows.get(position.index()).cloned()));
            // Each cell spans the full scroll viewport width so the scrollbar
            // stays on the pane's right edge while the message column centers
            // inside the reading measure.
            view()
                .w_full()
                .min_w(px(0.0))
                .px(move || px(inset.get()))
                .child(transcript_column().child(each(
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
    .bounces(false)
    .focusable(true)
    .element_ref(&list_ref)
    .key_at(move |index| rows.with(|rows| rows.get(index).map(|row| row.id)))
    .content_padding_top(|| {
        px(if style::is_mobile_layout() {
            space::SM
        } else {
            space::LG
        })
    })
    .fading_edge_length(style::reading_fading_edge)
    .row_gap(|| {
        px(if style::is_mobile_layout() {
            MOBILE_REPLY_GAP
        } else {
            REPLY_GAP
        })
    })
    .estimated_item_size(px(180.0))
    // The floating reading controls hang over the end of the stream. A list
    // footer is part of the list's own scroll extent, unlike parent padding,
    // so the last row (including the work footer) can clear the controls.
    .footer(view().h(px(dimension::COMPOSER_ACTION
        + COMPOSER_WRAP_INSET_TOP
        + space::XS)))
    // Registering `on_load_more_at_start` on an own-viewport virtual list opts
    // into NSH's native top-of-list splice anchoring (`visible_anchor`) even at
    // offset <= 0, eliminating top-edge jumps across prepends and fast scrolls.
    // The callback itself still respects user upward burst intent so mounts and
    // page arrivals never auto-drain a large session.
    .load_more_at_start_threshold(0.75)
    .on_load_more_at_start(move || {
        let allowed = {
            let controller = load_more_controller.borrow();
            active.get_untracked()
                && source.get_untracked().as_ref() == Some(&load_more_source)
                && !controller.spliced_underneath()
                && controller.earlier_burst_available()
        };
        if allowed {
            load_more_prefetch(false);
        }
    });
    let stream = stream
        .on_layout(move |_: &Bounds<Points>| {
            if source.get_untracked().as_ref() != Some(&layout_source) {
                return;
            }
            let env = layout_env(Instant::now());
            let command = layout_controller.borrow_mut().on_layout(&env);
            if let Some(command) = command {
                layout_commands(&[command]);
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
                let env = key_env(Instant::now());
                let outcome = key_controller.borrow_mut().on_key_up(&env);
                if outcome.invalidate_navigation {
                    key_navigation.update(|generation| {
                        *generation = generation.wrapping_add(1);
                    });
                }
                if let Some(following) = outcome.follow {
                    key_apply_follow(following);
                }
            } else if downward {
                if event.key.as_ref() == "End" {
                    let env = key_env(Instant::now());
                    let (outcome, command) = key_controller.borrow_mut().on_key_end(&env);
                    if let Some(following) = outcome.follow {
                        key_apply_follow(following);
                    }
                    if let Some(command) = command {
                        key_commands(&[command]);
                    }
                } else {
                    let env = key_env(Instant::now());
                    key_controller.borrow_mut().on_key_down(&env);
                }
            }
        })
        .on_wheel(move |event: &WheelEvent| {
            if !active.get_untracked() || source.get_untracked().as_ref() != Some(&wheel_source) {
                return;
            }
            let delta = event.delta.xy().1;
            let env = wheel_env(Instant::now());
            let restored = wheel_restored.get();
            let outcome =
                wheel_controller
                    .borrow_mut()
                    .on_wheel(&env, delta, restored, handoff.is_some());
            if outcome.invalidate_navigation {
                wheel_navigation.update(|generation| {
                    *generation = generation.wrapping_add(1);
                });
            }
            if let Some(following) = outcome.follow {
                wheel_apply_follow(following);
            }
            if outcome.earlier_prefetch {
                wheel_prefetch(false);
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
            let env = scroll_env(Instant::now());
            let geometry = paging::ScrollGeometry {
                content: event.content_size,
                viewport: event.size,
                zoom_scale: event.zoom_scale,
            };
            let outcome = scroll_controller
                .borrow_mut()
                .on_scroll(&env, event.offset, geometry);
            let (geometry_now, at_start_now, at_latest_now) = {
                let controller = scroll_controller.borrow();
                (
                    controller.geometry(),
                    controller.at_start(),
                    controller.at_latest(),
                )
            };
            layout_geometry.set(geometry_now);
            at_start.set(at_start_now);
            at_latest.set(at_latest_now);
            if !outcome.commands.is_empty() {
                scroll_commands(&outcome.commands);
            }
            if let Some(following) = outcome.follow {
                scroll_apply_follow(following);
            }
            if outcome.invalidate_navigation {
                scroll_navigation.update(|generation| {
                    *generation = generation.wrapping_add(1);
                });
            }
            if outcome.earlier_demand {
                scroll_prefetch(false);
            }
            if outcome.newer_demand {
                scroll_newer_demand();
            }
            if outcome.report_viewport {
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
        .on_scroll_drag_start(move |_: &Point<Points>| {
            drag_controller.borrow_mut().drag_start(Instant::now());
        })
        .on_scroll_drag_end(move |_: &Point<Points>| {
            drag_end_controller.borrow_mut().drag_end(Instant::now());
        })
        .on_momentum_start(move |_: &Point<Points>| {
            momentum_start_controller
                .borrow_mut()
                .momentum_start(Instant::now());
        })
        .on_momentum_end(move |_: &Point<Points>| {
            momentum_end_controller
                .borrow_mut()
                .momentum_end(Instant::now());
        })
        .on_scroll_end(move |_: &Point<Points>| {
            let env = scroll_end_env(Instant::now());
            finish_scroll(&scroll_end_controller, &env, scroll_end_commands.as_ref());
        });
    let stream = {
        let stream = stream;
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
            status: paging.as_ref().map(|paging| paging.status),
            has_earlier: paging.as_ref().map(|paging| paging.has_earlier),
            detached: paging.as_ref().map(|paging| paging.detached),
            local_failure: local_failed,
            at_start: at_start.read_only(),
            retry: Rc::new(move || request(true)),
            copy,
        }))
}

#[allow(clippy::too_many_arguments)] // Keeps the restore fence explicit at the seam.
async fn settle_anchor(
    list_ref: ElementRef,
    controller: Rc<RefCell<ScrollController>>,
    rows: Memo<Arc<Vec<TranscriptRow>>>,
    active: Memo<bool>,
    follow: Memo<bool>,
    source: Memo<Option<ReadingSource>>,
    expected_source: ReadingSource,
    navigation: Signal<u64>,
    generation: u64,
    gesture: u64,
    target: paging::EdgeAnchor,
) {
    for _ in 0..4 {
        if !active.get_untracked()
            || source.get_untracked().as_ref() != Some(&expected_source)
            || navigation.get_untracked() != generation
            || controller.borrow().gesture() != gesture
        {
            return;
        }
        let Some(target_index) =
            rows.with_untracked(|rows| paging::resolve_anchor_index(rows, target))
        else {
            return;
        };
        let Some(position) = list_ref.measure_scroll_position().await else {
            return;
        };
        if !active.get_untracked()
            || source.get_untracked().as_ref() != Some(&expected_source)
            || navigation.get_untracked() != generation
            || controller.borrow().gesture() != gesture
        {
            return;
        }
        let Some(command) = controller.borrow_mut().anchor_correction(
            Instant::now(),
            active.get_untracked(),
            follow.get_untracked(),
            true,
            target_index,
            target.intra,
            position.index as usize,
            position.offset.0,
        ) else {
            return;
        };
        let ScrollCommand::ToIndex { index, intra } = command else {
            return;
        };
        let _guard = controller.borrow().enter_programmatic();
        list_ref.scroll_to_index(index as u32, percentage(0.0), px(-intra), false);
        let _ = list_ref.measure_scroll_position().await;
        nsh_core::element::next_frame().await;
    }
}

/// The composer places this action under its own retained host.
pub fn jump_latest(
    source: Memo<Option<ReadingSource>>,
    rows: Memo<Arc<Vec<TranscriptRow>>>,
    reading: ReadingState,
    navigation: MessageNavigation,
    detached: Memo<bool>,
    copy: ViewCopy,
) -> impl IntoElement {
    let label = || crate::i18n::SessionsMessage::SessionJumpLatest;
    // The composer centers this circular action; the transcript's final
    // inset clears its floating hit region.
    morino_ui_kit::style::elevated_round_icon_button("arrow-down")
        .style_when(
            move || {
                !detached.get() && (reading.at_latest.get() || rows.with(|rows| rows.is_empty()))
            },
            |s| s.hidden(),
        )
        .accessibility_label(move || {
            Some(
                copy.with(|i18n| i18n.borrow_mut().tr_ref(label(), &[]))
                    .into(),
            )
        })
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
    untracked(|| {
        navigation
            .generation
            .update(|epoch| *epoch = epoch.wrapping_add(1));
        navigation
            .local_jump
            .update(|epoch| *epoch = epoch.wrapping_add(1));
    });
    reading.clear_dormant_anchor(&source);
    set_follow(reading.intents, source, true);
    if detached {
        (navigation.send)(Navigation::JumpLatest);
    } else {
        // An already connected transcript can follow without dropping pages.
        (navigation.send)(Navigation::Follow(true));
        untracked(|| {
            reading
                .follow_request
                .update(|epoch| *epoch = epoch.wrapping_add(1));
        });
    }
}
