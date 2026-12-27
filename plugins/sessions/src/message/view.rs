//! The one NSH message-row renderer, for parent sessions and child readings.
//!
//! Keyed native reading rows over [`crate::message::rows`]. Group order and children
//! come from Presentation/ActivityGroups, never UI matching. The view owns
//! disclosure, focus and native geometry only.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use morino_plugin_sdk::i18n::{I18n, format::SystemTimeZone, message::UiValue};
use morino_ui_kit::{
    button::{ButtonSize, ButtonTone},
    design::FeedbackLevel,
    file_links::{FileOpenHost, file_token},
    style::{self, ColorRole, ModernStyled, dimension, shape::CODE, space, typography},
};
use morino_ui_text::{
    TextDocument, image,
    image::ImageRequest,
    markdown::ImageSourceHost,
    native::{self, ReadingKind},
};
use nsh_core::{
    element::{LayoutTransition, Spring},
    prelude::*,
};

use crate::message::{
    rows::{
        ActivityVisual, RowId, RowPresentation, Section, SectionKey, SectionPresentation,
        TranscriptRow, find_section,
    },
    style::{
        dimension::{
            MESSAGE_BUBBLE_X, MESSAGE_BUBBLE_Y, MESSAGE_COPY_TOP, MOBILE_REPLY_GAP,
            MOBILE_TOOL_GROUP_CHILD_INSET_END, MOBILE_TOOL_GROUP_CHILD_INSET_START,
            MOBILE_TURN_GAP, MOBILE_USER_MESSAGE_FRACTION, MOBILE_USER_MESSAGE_INSET_X,
            MOBILE_USER_MESSAGE_INSET_Y, REPLY_GAP, TOOL_GROUP_CHILD_INSET_END,
            TOOL_GROUP_CHILD_INSET_START, TOOL_GROUP_MAX, TURN_GAP, USER_MESSAGE_FRACTION,
            USER_MESSAGE_METADATA_GAP, USER_MESSAGE_METADATA_HEIGHT,
        },
        motion::{DISCLOSURE_COLLAPSE_MS, MESSAGE_EMERGE_MS, MESSAGE_ENTER_MS},
        shape::{MESSAGE, MESSAGE_TAIL, MOBILE_MESSAGE, MOBILE_TOOL_GROUP, TOOL_GROUP},
        surface::TOOL_HOVER_EDGE,
        typography::{MOBILE_USER_MESSAGE, TOOL_COMMAND},
    },
};

mod header;
mod media;
mod reading;
mod reply;
mod stream_fade;
mod user_preview;

/// State belongs to source RowIds, not mounted branches or mutable summaries.
pub type Disclosures = Signal<HashMap<RowId, bool>>;

/// Reactive application locale, shared with the client rather than a second catalog.
pub type ViewCopy = ReadSignal<Rc<RefCell<I18n>>>;

/// Where a row is read. Both use the same tree, keys and revalidation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStyle {
    /// The parent session's reading column: user rows align right with one
    /// message-level Copy; technical sections keep their raw source actions.
    Session,
    /// A child conversation inside the auxiliary pane: full-width rows. User
    /// metadata follows the shared policy; other rows have no section copy.
    Child,
}

/// How far below its slot a confirmed send's user row begins its rise.
pub const RISE_FROM_COMPOSER: f32 = 96.0;

/// Host-owned composer-to-bubble flight coordination.
///
/// This flag lives on the window state, not in the rendering pass: NSH does
/// not rebuild it between commits, so a retained row reads the same flag the
/// send observer updates.
#[derive(Clone)]
pub struct SendFlightHost {
    /// True from a prompt send until its user row has risen into place.
    pub expecting_fresh_user: Rc<Cell<bool>>,
}

/// A group whose header starts past this fraction of the viewport reveals from
/// its bottom, so its header moves up instead of pushing content off-screen.
const LOWER_HALF: f32 = 0.5;

/// Whether a disclosure header's tail sits in the viewport's lower half, where
/// the reveal should grow upward instead of pushing content below the fold.
fn reveal_is_upward(header_tail: f32, viewport_top: f32, viewport_height: f32) -> bool {
    header_tail - viewport_top > viewport_height * LOWER_HALF
}

/// Optional transcript scroll context for bottom-boundary disclosure handling.
#[derive(Clone)]
pub struct TranscriptScrollAnchor {
    pub list_ref: ElementRef,
    pub at_bottom_with_surplus: Rc<dyn Fn() -> bool>,
    pub on_disclosure_opened: Rc<dyn Fn()>,
    /// Shift the transcript by an upward reveal's height growth so a lower-half
    /// group keeps its bottom edge instead of growing off-screen downward.
    pub scroll_by: Rc<dyn Fn(f32)>,
    /// Guarded scroll-to-end used during bottom-anchored collapse animations.
    pub scroll_to_end: Rc<dyn Fn()>,
}

/// Reading-local derived state shared by every keyed row. Create once outside
/// the row `each`: reply ownership is projected once, not searched per action.
#[derive(Clone, Copy)]
pub struct Reading {
    current: Memo<Arc<Vec<TranscriptRow>>>,
    replies: Memo<HashMap<RowId, reply::Reply>>,
    tail: ReadSignal<Rc<RefCell<TailTracker>>>,
    turn_breaks: Memo<HashSet<RowId>>,
}

struct TailTracker {
    initialized: bool,
    last_len: usize,
    last_tail: Option<RowId>,
    fresh_user: Option<RowId>,
    fresh_assistant: Option<RowId>,
}

impl Reading {
    pub fn new(current: Memo<Vec<TranscriptRow>>) -> Self {
        Self::from_arc(computed(move || Arc::new(current.get())))
    }

    pub fn from_arc(current: Memo<Arc<Vec<TranscriptRow>>>) -> Self {
        let flight = use_context::<SendFlightHost>().map(|host| host.expecting_fresh_user);
        let expecting_fresh = flight.as_ref().is_some_and(|flag| flag.get());
        let initial_rows = current.with_untracked(|rows| {
            let last = rows.last();
            let first_fresh_user = expecting_fresh
                && rows.len() <= 2
                && rows
                    .first()
                    .is_some_and(|row| row.presentation == RowPresentation::User);
            let first_fresh_assistant = expecting_fresh
                && rows.len() <= 2
                && last.is_some_and(|row| row.presentation == RowPresentation::Assistant);
            (
                !rows.is_empty(),
                rows.len(),
                last.map(|row| row.id),
                first_fresh_user.then(|| rows[0].id),
                first_fresh_assistant.then(|| last.unwrap().id),
            )
        });
        let tracker = Rc::new(RefCell::new(TailTracker {
            initialized: initial_rows.0,
            last_len: initial_rows.1,
            last_tail: initial_rows.2,
            fresh_user: initial_rows.3,
            fresh_assistant: initial_rows.4,
        }));
        let tail = signal_with(tracker, SignalEquals::Never).read_only();
        Self {
            current,
            turn_breaks: computed(move || current.with(|rows| turn_breaks(rows))),
            replies: computed(move || {
                let expecting = flight.as_ref().is_some_and(|flag| flag.get());
                current.with(|rows| {
                    tail.with_untracked(|tracker| sync_tail(rows, tracker, expecting));
                    reply::project(rows)
                })
            }),
            tail,
        }
    }

    pub fn message_row(
        self,
        row: ReadSignal<TranscriptRow>,
        disclosures: Disclosures,
        style_kind: RowStyle,
        copy: ViewCopy,
    ) -> AnyElement {
        let breaks = self.turn_breaks;
        let id = row.get_untracked().id;
        view()
            .w_full()
            .min_w(px(0.0))
            .pb(move || {
                px(if breaks.with(|breaks| breaks.contains(&id)) {
                    if style::is_mobile_layout() {
                        MOBILE_TURN_GAP - MOBILE_REPLY_GAP
                    } else {
                        TURN_GAP - REPLY_GAP
                    }
                } else {
                    0.0
                })
            })
            .child(row_in_context(
                row,
                disclosures,
                self.current,
                self.replies,
                self.tail,
                style_kind,
                copy,
                computed(|| false),
            ))
            .into_element()
    }
}

// Charge a turn break to the preceding row. Prepending history must never
// change the leading inset of an already visible row or shift its anchor.
fn turn_breaks(rows: &[TranscriptRow]) -> HashSet<RowId> {
    let user = |row: &TranscriptRow| row.presentation == RowPresentation::User;
    rows.windows(2)
        .filter(|pair| user(&pair[0]) != user(&pair[1]))
        .map(|pair| pair[0].id)
        .collect()
}

/// NSH each keeps this owner while the source row's content signal changes.
/// `current` is the live row tree the row belongs to; actions revalidate
/// against it before acting. For a list, create one [`Reading`] outside `each`
/// and call [`Reading::message_row`]; this single-row convenience creates its
/// own reply projection and does not share derived work across calls.
pub fn message_row(
    row: ReadSignal<TranscriptRow>,
    disclosures: Disclosures,
    current: Memo<Vec<TranscriptRow>>,
    style_kind: RowStyle,
    copy: ViewCopy,
) -> AnyElement {
    Reading::new(current).message_row(row, disclosures, style_kind, copy)
}

/// Group ancestry is independent of the session/auxiliary reading style. Keep
/// it reactive through recursion without replacing keyed child owners on open.
#[allow(clippy::too_many_arguments)] // Keep rendering inputs and actions explicit.
fn row_in_context(
    row: ReadSignal<TranscriptRow>,
    disclosures: Disclosures,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    replies: Memo<HashMap<RowId, reply::Reply>>,
    tail: ReadSignal<Rc<RefCell<TailTracker>>>,
    style_kind: RowStyle,
    copy: ViewCopy,
    grouped: Memo<bool>,
) -> AnyElement {
    when(
        move || row.with(|row| row.presentation == RowPresentation::User),
        move || user_message(row, current, disclosures, tail, style_kind, copy),
    )
    .otherwise(move || {
        standard_message(
            row,
            disclosures,
            current,
            replies,
            tail,
            style_kind,
            copy,
            grouped,
        )
    })
    .into_element()
}

#[allow(clippy::too_many_arguments)] // Keep rendering inputs and actions explicit.
fn standard_message(
    row: ReadSignal<TranscriptRow>,
    disclosures: Disclosures,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    replies: Memo<HashMap<RowId, reply::Reply>>,
    tail: ReadSignal<Rc<RefCell<TailTracker>>>,
    style_kind: RowStyle,
    copy: ViewCopy,
    grouped: Memo<bool>,
) -> AnyElement {
    let id = row.get_untracked().id;
    let scroll_anchor = use_context::<TranscriptScrollAnchor>();
    let flight = use_context::<SendFlightHost>().map(|host| host.expecting_fresh_user);
    let allow_initial_fade = tail.with_untracked(|tracker| {
        let expecting = flight.as_ref().is_some_and(|flag| flag.get());
        current.with_untracked(|rows| sync_tail(rows, tracker, expecting));
        let mut state = tracker.borrow_mut();
        if state.fresh_assistant == Some(id) {
            state.fresh_assistant = None;
            true
        } else {
            false
        }
    });
    let open =
        computed(move || disclosures.with(|states| states.get(&id).copied().unwrap_or(false)));
    let disclosable = computed(move || row.with(header::can_disclose));
    let compact = computed(move || {
        row.with(|row| {
            !row.group
                && (row.compact_info
                    || (grouped.get()
                        && header::can_disclose(row)
                        && matches!(
                            row.activity_visual,
                            ActivityVisual::Tool | ActivityVisual::Thinking | ActivityVisual::Code
                        )))
        })
    });
    let alert = computed(move || row.with(|row| row.alert));
    let child_grouped = computed(move || grouped.get() || row.with(|row| row.group));
    // Collapsed disclosable rows must not eagerly build TextDocument/TextView
    // and CoreText buffers until expanded; once visited, keep them mounted so
    // collapse/reopen preserves text selection and formatting toggles.
    let sections_visited = Cell::new(false);
    let mount_sections = computed(move || {
        if !disclosable.get() || open.get() {
            sections_visited.set(true);
        }
        sections_visited.get()
    });
    // A cold, collapsed group must not construct every descendant just to hide
    // it. Once visited, keep those owners across collapse (selection, local
    // scroll and independent child disclosure are not reconstructible here).
    let visited = Cell::new(false);
    let is_group = row.with(|row| row.group);
    let children_rows = computed(move || row.with(|row| row.children.clone()));
    let mount_children = computed(move || {
        if !is_group || open.get() {
            visited.set(true);
        }
        visited.get()
    });
    let empty = move || {
        row.with(|row| {
            !row.sections.iter().any(has_section_content)
                && (!is_group || row.children.is_empty())
                && (row.summary.is_empty() || is_group)
        })
    };
    let has_header = computed(move || row.with(header::has_header));
    let show_summary = computed(move || {
        row.with(|row| {
            !row.summary.is_empty() && !row.sections.iter().any(has_section_content) && !is_group
        })
    });
    let reply_selection = reply::selection(row, replies, style_kind == RowStyle::Session);
    let reveal_region = element_ref();
    let header_region = element_ref();
    let upward_open = Rc::new(Cell::new(false));
    let last_reveal_height = Rc::new(Cell::new(0.0_f32));
    let shown = Cell::new(open.get_untracked());
    let animating = signal(false);
    let open_height = signal(0.0_f32);
    let top_down_height: Signal<Option<f32>> = signal(None);
    let reveal_task: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
        Rc::new(RefCell::new(None));
    let cleanup_task = Rc::clone(&reveal_task);
    cleanup(move || {
        if let Some(handle) = cleanup_task.borrow_mut().take() {
            handle.cancel();
        }
    });
    let effect_anchor = scroll_anchor.clone();
    let layout_anchor = effect_anchor.clone();
    let effect_upward = upward_open.clone();
    let effect_last = last_reveal_height.clone();
    effect(move || {
        let is_open = open.get();
        if !disclosable.get_untracked() {
            shown.set(is_open);
            untracked(|| {
                animating.set(false);
                top_down_height.set(None);
            });
            effect_upward.set(false);
            effect_last.set(0.0);
            return;
        }
        if shown.replace(is_open) == is_open {
            return;
        }
        if let Some(handle) = reveal_task.borrow_mut().take() {
            handle.cancel();
        }
        if reduce_motion() {
            untracked(|| {
                animating.set(false);
                top_down_height.set(None);
            });
            effect_upward.set(false);
            effect_last.set(0.0);
            return;
        }
        if is_open {
            untracked(|| top_down_height.set(None));
            effect_upward.set(false);
            effect_last.set(0.0);
            if let Some(anchor) = &effect_anchor {
                (anchor.on_disclosure_opened)();
            }
            let motion = LayoutTransition::spring(Spring::new(180.0));
            let duration_ms = (motion.run_ms() as u64).max(1);
            if is_group && effect_anchor.is_some() {
                // A group whose header sits in the lower half reveals from its
                // bottom: hold it closed for the current-commit measurement,
                // then grow while the transcript follows by the same height so
                // the group does not expand off-screen downward.
                untracked(|| {
                    top_down_height.set(Some(0.0));
                    animating.set(true);
                });
                let header = header_region;
                let list = effect_anchor.as_ref().map(|anchor| anchor.list_ref);
                let region = reveal_region;
                let upward = effect_upward.clone();
                let last_height = effect_last.clone();
                let open_state = open;
                let animating_state = animating;
                let held_height = top_down_height;
                let task_slot = Rc::clone(&reveal_task);
                *task_slot.borrow_mut() = Some(spawn(async move {
                    let below_middle = match (header.measure().await, list) {
                        (Some(header), Some(list)) => list.measure().await.is_some_and(|list| {
                            reveal_is_upward(
                                header.page.y.0 + header.frame.size.height.0,
                                list.page.y.0,
                                list.frame.size.height.0,
                            )
                        }),
                        _ => false,
                    };
                    if !open_state.get_untracked() || !animating_state.get_untracked() {
                        return;
                    }
                    upward.set(below_middle);
                    last_height.set(0.0);
                    // Register the spring before lifting the zero-height hold,
                    // so no frame can render the body fully open first.
                    region.animate_layout(motion);
                    held_height.set(None);
                    nsh_core::element::timer(Duration::from_millis(duration_ms)).await;
                    upward.set(false);
                    animating_state.set(false);
                }));
            } else {
                reveal_region.animate_layout(motion);
                untracked(|| animating.set(true));
                let task_slot = Rc::clone(&reveal_task);
                *task_slot.borrow_mut() = Some(spawn(async move {
                    nsh_core::element::timer(Duration::from_millis(duration_ms)).await;
                    animating.set(false);
                }));
            }
            return;
        }
        effect_upward.set(false);
        effect_last.set(0.0);
        let bottom_surplus = effect_anchor
            .as_ref()
            .is_some_and(|anchor| (anchor.at_bottom_with_surplus)());
        let h0 = open_height.get_untracked();
        if bottom_surplus && h0 > 1.0 {
            // At the bottom boundary with surplus content above, shrink height
            // frame-by-frame while keeping the bottom anchored so the collapse
            // flows naturally from top to bottom.
            untracked(|| {
                top_down_height.set(Some(h0));
                animating.set(true);
            });
            let task_slot = Rc::clone(&reveal_task);
            let scroll_to_end = effect_anchor
                .as_ref()
                .map(|anchor| Rc::clone(&anchor.scroll_to_end));
            let started = Instant::now();
            *task_slot.borrow_mut() = Some(spawn(async move {
                loop {
                    nsh_core::element::timer(Duration::from_millis(16)).await;
                    let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
                    let t = (elapsed_ms / DISCLOSURE_COLLAPSE_MS).clamp(0.0, 1.0);
                    let eased = 1.0 - (1.0 - t).powi(3);
                    let height = (h0 * (1.0 - eased)).max(0.0);
                    if t >= 1.0 {
                        batch(|| {
                            top_down_height.set(None);
                            animating.set(false);
                            if let Some(scroll_to_end) = &scroll_to_end {
                                scroll_to_end();
                            }
                        });
                        break;
                    }
                    batch(|| {
                        top_down_height.set(Some(height));
                        if let Some(scroll_to_end) = &scroll_to_end {
                            scroll_to_end();
                        }
                    });
                }
            }));
        } else {
            untracked(|| top_down_height.set(None));
            let motion = LayoutTransition::spring(Spring::new(180.0));
            reveal_region.animate_layout(motion);
            untracked(|| animating.set(true));
            let duration_ms = (motion.run_ms() as u64).max(1);
            let task_slot = Rc::clone(&reveal_task);
            *task_slot.borrow_mut() = Some(spawn(async move {
                nsh_core::element::timer(Duration::from_millis(duration_ms)).await;
                animating.set(false);
            }));
        }
    });
    view()
        .flex_col()
        .min_w(px(0.0))
        .w_full()
        .modern_type(typography::BODY)
        .style_when(style::is_mobile_layout, |s| {
            s.modern_type(typography::MOBILE_BODY)
        })
        .text_color(style::color(ColorRole::Body))
        // Explicit margins on nonempty regions, never a gap around an empty wrapper.
        .gap(px(0.0))
        // Reserve the frame geometry without painting it until expanded, so
        // children keep their width during animated collapse.
        .style_when(
            move || is_group && !grouped.get(),
            |s| {
                s.border(px(dimension::BORDER))
                    .border_color(AdaptiveColor::TRANSPARENT)
                    .adaptive_rounded(TOOL_GROUP, MOBILE_TOOL_GROUP)
            },
        )
        .style_when(
            move || is_group && !grouped.get() && open.get(),
            |s| {
                s.bg(style::surface_fill(style::SurfaceRole::ToolGroup))
                    .border_color(style::surface_edge(style::SurfaceRole::ToolGroup))
            },
        )
        .hover(|s| {
            s.style_when(
                move || is_group && !grouped.get() && open.get(),
                |s| s.border_color(style::neutral(TOOL_HOVER_EDGE)),
            )
        })
        // No clipping here: the disclosure button owns its focus ring.
        .style_when(
            move || {
                compact.get() && !row.with(|r| r.status_only) && (!disclosable.get() || open.get())
            },
            crate::message::style::style_code_box,
        )
        // A folded failure or warning keeps a quiet tone wash instead of an
        // outlined pill. The header icon carries the same tone, so severity
        // survives collapse; info rows stay unframed. Grouped children never
        // paint their own frame over the chain.
        .style_when(
            move || !grouped.get() && alert.get().is_some(),
            |s| {
                s.adaptive_rounded(TOOL_GROUP, MOBILE_TOOL_GROUP)
                    .border(px(0.0))
                    .bg(move || match alert.get() {
                        Some(FeedbackLevel::Error) => {
                            style::tint(ColorRole::DangerWash, 0.12).into()
                        }
                        Some(FeedbackLevel::Warning) => {
                            style::tint(ColorRole::Warning, 0.12).into()
                        }
                        _ => AdaptiveColor::TRANSPARENT,
                    })
            },
        )
        .child(when(
            move || has_header.get(),
            move || {
                view()
                    .element_ref(&header_region)
                    .flex_row()
                    .items_center()
                    .min_w(px(0.0))
                    .gap(px(space::MD))
                    .style_when(style::is_touch_layout, |s| {
                        s.gap(px(space::MOBILE_META_GAP))
                    })
                    .child(header::header(
                        row,
                        disclosures,
                        current,
                        open,
                        disclosable,
                        grouped,
                        copy,
                    ))
                    .child(when(
                        move || reply_selection.with(|s| s.as_ref().is_some_and(|s| s.footer)),
                        move || reply::render_copy(reply_selection, current, copy, true),
                    ))
            },
        ))
        // Hide, don't dispose: independently opened child rows keep their owners.
        // Only an aggregated group is a window. A single row's body (tool
        // output, notice, reply) flows with the transcript; turning prose into
        // a nested scroll area would trap reading inside the message.
        .child({
            let body = view()
                .flex_col()
                .min_w(px(0.0))
                .w_full()
                .gap(px(space::XS))
                .style_when(
                    move || has_header.get() && !is_group && (!disclosable.get() || open.get()),
                    |s| s.mt(px(REPLY_GAP)),
                )
                .style_when(
                    move || compact.get(),
                    |s| s.modern_type(TOOL_COMMAND).gap(px(0.0)),
                )
                .child(when(
                    move || show_summary.get(),
                    move || {
                        text(move || row.with(|row| row.summary.clone()))
                            .modern_type(typography::BODY)
                            .text_color(style::color(ColorRole::Body))
                            .style_when(
                                move || compact.get(),
                                |s| {
                                    s.modern_type(TOOL_COMMAND)
                                        .px(px(space::SM))
                                        .py(px(space::XS))
                                },
                            )
                    },
                ))
                .child(when(
                    move || mount_sections.get(),
                    move || {
                        #[derive(Clone, Copy, PartialEq, Eq)]
                        struct SectionLayoutMeta {
                            position: usize,
                            divider: bool,
                            payload: bool,
                            last: bool,
                        }
                        let sections = each(
                            move || {
                                row.with(|row| {
                                    row.sections
                                        .iter()
                                        .filter(|section| has_section_content(section))
                                        .cloned()
                                        .collect::<Vec<_>>()
                                })
                            },
                            |section| section.key,
                            move |section, _| {
                                let meta = computed(move || {
                                    let is_compact = compact.get();
                                    let (key, is_code_text) = section.with(|s| {
                                        (
                                            s.key,
                                            s.presentation == SectionPresentation::Code
                                                && !s.text.is_empty(),
                                        )
                                    });
                                    row.with(|row| {
                                        let mut position = 0usize;
                                        let mut last_key = None;
                                        for (seen_count, s) in row
                                            .sections
                                            .iter()
                                            .filter(|s| has_section_content(s))
                                            .enumerate()
                                        {
                                            if s.key == key {
                                                position = seen_count;
                                            }
                                            last_key = Some(s.key);
                                        }
                                        let payload = is_code_text
                                            && matches!(
                                                row.activity_visual,
                                                ActivityVisual::Tool | ActivityVisual::Code
                                            );
                                        SectionLayoutMeta {
                                            position,
                                            divider: is_compact && position > 0,
                                            payload,
                                            last: last_key == Some(key),
                                        }
                                    })
                                });
                                let payload = computed(move || meta.get().payload);
                                let last = computed(move || meta.get().last);
                                view()
                                    .flex_col()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .style_when(
                                        move || compact.get() && !payload.get(),
                                        |s| {
                                            s.rounded(px(CODE))
                                                .style_when(style::is_touch_layout, |s| {
                                                    s.border_curve(BorderCurve::Continuous)
                                                })
                                                .px(px(space::SM))
                                                .py(px(space::XS))
                                        },
                                    )
                                    .style_when(
                                        move || {
                                            let m = meta.get();
                                            compact.get() && !m.payload && m.position % 2 == 1
                                        },
                                        |s| s.bg(style::color(ColorRole::Chrome)),
                                    )
                                    .style_when(
                                        move || meta.get().divider,
                                        |s| {
                                            s.border_t(px(dimension::BORDER))
                                                .border_color(style::color(ColorRole::SoftBorder))
                                        },
                                    )
                                    .child(section_body(
                                        section,
                                        row,
                                        current,
                                        style_kind,
                                        copy,
                                        payload,
                                        compact,
                                        last,
                                        allow_initial_fade,
                                        false,
                                    ))
                            },
                        );
                        view()
                            .flex_col()
                            .min_w(px(0.0))
                            .w_full()
                            .style_when(
                                move || {
                                    !row.with(|row| row.sections.iter().any(has_section_content))
                                },
                                |s| s.hidden(),
                            )
                            .style_when(move || compact.get(), |s| s.gap(px(0.0)))
                            .style_when(
                                move || {
                                    row.with(|row| row.activity_visual == ActivityVisual::Thinking)
                                },
                                |s| s.text_color(style::color(ColorRole::Muted)),
                            )
                            .child(sections)
                    },
                ))
                .child(
                    view()
                        .flex_col()
                        .min_w(px(0.0))
                        .w_full()
                        .gap(px(space::XS))
                        .style_when(
                            move || !is_group && children_rows.with(Vec::is_empty),
                            |s| s.hidden(),
                        )
                        .style_when(
                            move || row.with(|row| row.group),
                            |s| {
                                s.pl(px(TOOL_GROUP_CHILD_INSET_START))
                                    .pr(px(TOOL_GROUP_CHILD_INSET_END))
                                    .gap(px(1.0))
                                    .pb(px(space::XS))
                                    .style_when(style::is_mobile_layout, |s| {
                                        s.pl(px(MOBILE_TOOL_GROUP_CHILD_INSET_START))
                                            .pr(px(MOBILE_TOOL_GROUP_CHILD_INSET_END))
                                    })
                            },
                        )
                        .child(when(
                            move || mount_children.get(),
                            move || {
                                let child_tail = signal_with(
                                    Rc::new(RefCell::new(TailTracker {
                                        initialized: true,
                                        last_len: 0,
                                        last_tail: None,
                                        fresh_user: None,
                                        fresh_assistant: None,
                                    })),
                                    SignalEquals::Never,
                                )
                                .read_only();
                                if is_group {
                                    list(
                                        move || children_rows.with(Vec::len),
                                        move |position| {
                                            let bound = computed(move || {
                                                children_rows.with(|rows| {
                                                    rows.get(position.index()).cloned()
                                                })
                                            });
                                            each(
                                                move || bound.get().into_iter().collect::<Vec<_>>(),
                                                |child| child.id,
                                                move |child, _| {
                                                    row_in_context(
                                                        child,
                                                        disclosures,
                                                        current,
                                                        replies,
                                                        child_tail,
                                                        style_kind,
                                                        copy,
                                                        child_grouped,
                                                    )
                                                },
                                            )
                                        },
                                    )
                                    .key_at(move |index| {
                                        children_rows
                                            .with(|rows| rows.get(index).map(|child| child.id))
                                    })
                                    .viewport(ListViewport::Parent)
                                    .estimated_item_size(px(26.0))
                                    .row_gap(px(1.0))
                                    .w_full()
                                    .min_w(px(0.0))
                                    .into_element()
                                } else {
                                    each(
                                        move || children_rows.get(),
                                        |child| child.id,
                                        move |child, _| {
                                            row_in_context(
                                                child,
                                                disclosures,
                                                current,
                                                replies,
                                                child_tail,
                                                style_kind,
                                                copy,
                                                child_grouped,
                                            )
                                        },
                                    )
                                    .into_element()
                                }
                            },
                        )),
                );
            let payload: AnyElement = if row.with(|row| row.group) {
                scroll()
                    .scrollbar(true)
                    .flex_none()
                    .w_full()
                    .min_w(px(0.0))
                    .max_h(px(TOOL_GROUP_MAX))
                    .style_when(
                        move || compact.get(),
                        |s| {
                            s.bg(style::color(ColorRole::Pane))
                                .rounded_b(px(CODE))
                                .style_when(style::is_touch_layout, |s| {
                                    s.border_curve(BorderCurve::Continuous)
                                })
                                .border_t(px(dimension::BORDER))
                                .border_color(style::color(ColorRole::SoftBorder))
                        },
                    )
                    .child(body)
                    .into_element()
            } else {
                body.flex_none()
                    .style_when(
                        move || compact.get(),
                        |s| {
                            s.bg(style::color(ColorRole::Pane))
                                .rounded_b(px(CODE))
                                .style_when(style::is_touch_layout, |s| {
                                    s.border_curve(BorderCurve::Continuous)
                                })
                                .border_t(px(dimension::BORDER))
                                .border_color(style::color(ColorRole::SoftBorder))
                        },
                    )
                    .into_element()
            };
            let layout_upward = upward_open.clone();
            let layout_height = last_reveal_height.clone();
            view()
                .element_ref(&reveal_region)
                .flex_col()
                .w_full()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| {
                    let height = bounds.size.height.0;
                    if open.get_untracked() && animating.get_untracked() && layout_upward.get() {
                        let previous = layout_height.replace(height);
                        let delta = height - previous;
                        if delta > 0.0
                            && let Some(anchor) = &layout_anchor
                        {
                            (anchor.scroll_by)(delta);
                        }
                    } else {
                        layout_height.set(height);
                    }
                    if open.get_untracked()
                        && top_down_height.get_untracked().is_none()
                        && height > 0.0
                    {
                        open_height.set(height);
                    }
                })
                .style_with(move |s| {
                    if empty() {
                        s.hidden()
                    } else if !disclosable.get() {
                        s
                    } else if let Some(h) = top_down_height.get() {
                        s.overflow_hidden().justify_end().h(px(h))
                    } else if open.get() {
                        if animating.get() {
                            s.overflow_hidden()
                        } else {
                            s
                        }
                    } else if animating.get() {
                        s.overflow_hidden().h(px(0.0))
                    } else {
                        s.overflow_hidden().h(px(0.0)).invisible()
                    }
                })
                .child(payload)
                .into_element()
        })
        .child(when(
            move || reply_selection.with(|s| s.as_ref().is_some_and(|s| !s.footer)),
            move || {
                view()
                    .flex_row()
                    .w_full()
                    .min_w(px(0.0))
                    .justify_start()
                    .mt(px(MESSAGE_COPY_TOP))
                    .style_when(style::is_touch_layout, |s| s.mt(px(space::XS)))
                    .child(reply::render_copy(reply_selection, current, copy, false))
            },
        ))
        .into_element()
}

/// User prose has no header/empty child wrapper and no in-bubble action inset.
/// The full-width group owns hover across both the bubble and reserved metadata.
fn sync_tail(rows: &[TranscriptRow], tail: &RefCell<TailTracker>, expecting_fresh_user: bool) {
    let mut state = tail.borrow_mut();
    if !state.initialized {
        if let Some(last) = rows.last() {
            state.initialized = true;
            state.last_len = rows.len();
            state.last_tail = Some(last.id);
            if expecting_fresh_user
                && rows.len() <= 4
                && rows
                    .first()
                    .is_some_and(|row| row.presentation == RowPresentation::User)
            {
                state.fresh_user = Some(rows[0].id);
            }
            if expecting_fresh_user
                && rows.len() <= 4
                && last.presentation == RowPresentation::Assistant
            {
                state.fresh_assistant = Some(last.id);
            }
        }
    } else if let Some(last) = rows.last()
        && rows.len() > state.last_len
        && state.last_tail != Some(last.id)
    {
        let appended = state
            .last_tail
            .and_then(|prev| rows.iter().rposition(|row| row.id == prev))
            .map(|idx| &rows[idx + 1..])
            .or_else(|| expecting_fresh_user.then(|| &rows[state.last_len.min(rows.len())..]));
        state.last_len = rows.len();
        state.last_tail = Some(last.id);
        if let Some(appended) = appended {
            if let Some(user) = appended
                .iter()
                .rev()
                .find(|row| row.presentation == RowPresentation::User)
            {
                state.fresh_user = Some(user.id);
            }
            if let Some(assistant) = appended
                .iter()
                .rev()
                .find(|row| row.presentation == RowPresentation::Assistant)
            {
                state.fresh_assistant = Some(assistant.id);
            }
        }
    } else {
        state.last_len = rows.len();
        state.last_tail = rows.last().map(|row| row.id);
    }
}

fn user_message(
    row: ReadSignal<TranscriptRow>,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    disclosures: Disclosures,
    tail: ReadSignal<Rc<RefCell<TailTracker>>>,
    style_kind: RowStyle,
    copy: ViewCopy,
) -> AnyElement {
    let row_id = row.get_untracked().id;
    let flight = use_context::<SendFlightHost>().map(|host| host.expecting_fresh_user);
    tail.with_untracked(|tracker| {
        let expecting = flight.as_ref().is_some_and(|flag| flag.get());
        current.with_untracked(|rows| sync_tail(rows, tracker, expecting));
    });
    let fresh = tail.with_untracked(|tracker| {
        let mut state = tracker.borrow_mut();
        if state.fresh_user == Some(row_id) {
            state.fresh_user = None;
            true
        } else {
            false
        }
    });
    let settled = signal(!fresh);
    let flying = fresh && !reduce_motion() && flight.as_ref().is_some_and(|flag| flag.get());
    if flying && let Some(flag) = flight.as_ref() {
        // The row is laid out where it belongs on its first commit, so the
        // transcript never waits on the animation. It starts one composer-
        // height lower and settles into place on the next display frame.
        let flag = flag.clone();
        spawn(async move {
            nsh_core::element::next_frame().await;
            settled.set(true);
            flag.set(false);
        });
    }
    let animate = fresh && !flying && flight.is_none() && !reduce_motion();
    let emerged = signal(!animate);
    if animate {
        spawn(async move {
            nsh_core::element::timer(Duration::from_millis(16)).await;
            emerged.set(true);
        });
    }
    let actions = each(
        move || {
            row.with(|row| {
                let sources = user_copy_sources(row);
                (!sources.is_empty())
                    .then_some((row.id, sources))
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        },
        |source| source.clone(),
        move |source, _| {
            let (id, sources) = source.get_untracked();
            style::copy_action_button(false, move || {
                if current.with_untracked(|rows| {
                    crate::message::rows::find_row(rows, id).is_some_and(|row| {
                        row.presentation == RowPresentation::User
                            && user_copy_sources(row) == sources
                    })
                }) {
                    // Source joining/allocation is demand work, not a cost
                    // for every mounted (or collapsed) Copy affordance.
                    let raw = sources
                        .iter()
                        .map(|(_, text)| text.as_ref())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    TextDocument::new(format!("user-source-{id:?}"), raw.into()).copy_source();
                    true
                } else {
                    false
                }
            })
            .w(px(USER_MESSAGE_METADATA_HEIGHT))
            .h(px(USER_MESSAGE_METADATA_HEIGHT))
            .opacity(0.0)
            .style_when(style::is_touch_layout, |s| {
                s.w(px(dimension::MOBILE_TOUCH))
                    .h(px(dimension::MOBILE_TOUCH))
                    .opacity(0.85)
            })
            .group_hover_named("user-message", |s| s.opacity(1.0))
            .group_focus_within_named("user-message", |s| s.opacity(1.0))
            .accessibility_label(move || {
                Some(
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[])
                    })
                    .into(),
                )
            })
        },
    );
    view()
        .group_named("user-message")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(USER_MESSAGE_METADATA_GAP))
        .style_when(style::is_touch_layout, |s| s.gap(px(space::XXS)))
        .modern_type(typography::BODY)
        .style_when(
            move || flying,
            |s| {
                s.translate_y(move || {
                    px(if settled.get() {
                        0.0
                    } else {
                        RISE_FROM_COMPOSER
                    })
                })
                .opacity(move || if settled.get() { 1.0_f32 } else { 0.0_f32 })
                .style_when(
                    move || settled.get(),
                    |s| s.transition().duration(MESSAGE_ENTER_MS).ease_out(),
                )
            },
        )
        .style_when(
            move || animate,
            |s| {
                s.translate_y(move || px(if emerged.get() { 0.0 } else { 26.0 }))
                    .scale(move || if emerged.get() { 1.0_f32 } else { 0.94_f32 })
                    .opacity(move || if emerged.get() { 1.0_f32 } else { 0.0_f32 })
                    .transition()
                    .duration(MESSAGE_EMERGE_MS)
                    .ease_out()
            },
        )
        .child(
            view()
                .flex_col()
                .w_full()
                .min_w(px(0.0))
                .gap(px(space::SM))
                .child(when(
                    move || row.with(|row| row.sections.iter().any(Section::is_attachment)),
                    move || media::attachments(row, copy),
                ))
                .child(when(
                    move || row.with(|row| row.sections.iter().any(|s| !s.is_attachment())),
                    move || {
                        view()
                            .flex_col()
                            .min_w(px(0.0))
                            .w_full()
                            .px(px(MESSAGE_BUBBLE_X))
                            .py(px(MESSAGE_BUBBLE_Y))
                            .bg(style::color(ColorRole::UserMessage))
                            .border(px(dimension::BORDER))
                            .border_color(style::color(ColorRole::UserMessageBorder))
                            .modern_type(crate::message::style::typography::USER_MESSAGE)
                            .font_weight(crate::message::style::weight::USER_MESSAGE)
                            .rounded_tl(px(MESSAGE))
                            .rounded_tr(px(MESSAGE))
                            .rounded_bl(px(MESSAGE))
                            .rounded_br(px(MESSAGE_TAIL))
                            .style_when(style::is_mobile_layout, |s| {
                                s.px(px(MOBILE_USER_MESSAGE_INSET_X))
                                    .py(px(MOBILE_USER_MESSAGE_INSET_Y))
                                    .modern_type(MOBILE_USER_MESSAGE)
                                    .rounded_tl(px(MOBILE_MESSAGE))
                                    .rounded_tr(px(MOBILE_MESSAGE))
                                    .rounded_bl(px(MOBILE_MESSAGE))
                                    .rounded_br(px(MESSAGE_TAIL))
                                    .border_curve(BorderCurve::Continuous)
                            })
                            .style_when(
                                || style::is_mobile_layout() && style::is_android(),
                                |s| s.border_curve(BorderCurve::Circular),
                            )
                            .text_color(style::color(ColorRole::Text))
                            .style_when(
                                move || style_kind == RowStyle::Session,
                                |s| {
                                    s.w(auto())
                                        .max_w(nsh_core::geometry::relative(USER_MESSAGE_FRACTION))
                                        .style_when(style::is_mobile_layout, |s| {
                                            s.max_w(nsh_core::geometry::relative(
                                                MOBILE_USER_MESSAGE_FRACTION,
                                            ))
                                        })
                                        .ml(auto())
                                },
                            )
                            .child(user_preview::body(
                                row,
                                disclosures,
                                current,
                                copy,
                                each(
                                    move || {
                                        row.with(|row| {
                                            row.sections
                                                .iter()
                                                .filter(|s| !s.is_attachment())
                                                .cloned()
                                                .collect::<Vec<_>>()
                                        })
                                    },
                                    |section| section.key,
                                    move |section, _| {
                                        view().w_full().min_w(px(0.0)).child(section_body(
                                            section,
                                            row,
                                            current,
                                            style_kind,
                                            copy,
                                            computed(|| false),
                                            computed(|| false),
                                            computed(|| true),
                                            false,
                                            true,
                                        ))
                                    },
                                ),
                            ))
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .w_full()
                .h(px(USER_MESSAGE_METADATA_HEIGHT))
                .style_when(style::is_touch_layout, |s| s.h(px(dimension::MOBILE_TOUCH)))
                .flex_shrink(0.0)
                .gap(px(space::XS))
                .opacity(0.0)
                .group_hover_named("user-message", |s| s.opacity(1.0))
                .group_focus_within_named("user-message", |s| s.opacity(1.0))
                .child(
                    text(move || {
                        row.with(|row| {
                            row.sent_at
                                .and_then(|sent_at| sent_at.local_hhmm(&SystemTimeZone))
                                .unwrap_or_default()
                        })
                    })
                    .modern_secondary()
                    .text_color(style::color(ColorRole::Muted)),
                )
                .child(actions),
        )
        .into_element()
}

// Copy the message text and image source labels, not the separate file snapshots.
// A file can be selected and copied in its own preview.
fn user_copy_sources(row: &TranscriptRow) -> Vec<(SectionKey, Arc<str>)> {
    row.sections
        .iter()
        .filter(|section| section.file.is_none())
        .map(|section| (section.key, section.text.clone()))
        .collect()
}

#[allow(clippy::too_many_arguments)] // Keep rendering inputs and actions explicit.
fn section_body(
    section: ReadSignal<Section>,
    row: ReadSignal<TranscriptRow>,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    style_kind: RowStyle,
    copy: ViewCopy,
    payload: Memo<bool>,
    compact: Memo<bool>,
    last: Memo<bool>,
    allow_initial_fade: bool,
    user_bubble: bool,
) -> AnyElement {
    let key = section.get_untracked().key;
    let wrap = signal(true);
    let formatted = signal(false);
    let formatted_text = computed(move || {
        section.with(|s| {
            s.formatted_display()
                .map(|formatted| Arc::<str>::from(formatted.as_ref()))
        })
    });
    let json_switch = computed(move || {
        payload.get()
            && section.with(|s| matches!(&s.kind, ReadingKind::Code(Some(lang)) if lang == "json"))
            && formatted_text.with(Option::is_some)
    });
    let document = section_document_with_formatted(
        section,
        computed(move || !json_switch.get() || formatted.get()),
        Some(formatted_text),
    );
    let kind = computed(move || section.with(|section| section.kind.clone()));
    let file_host = use_context::<FileOpenHost>();
    let image_host = use_context::<ImageSourceHost>();
    let prose =
        computed(move || section.with(|section| section.presentation == SectionPresentation::Body));
    let stream_fade = (row.with_untracked(|row| row.presentation == RowPresentation::Assistant))
        .then(|| {
            (
                computed(move || section.with(|s| s.streaming)),
                allow_initial_fade,
            )
        });
    let inset_code = computed(move || compact.get() || payload.get());
    let copy_eligible = computed(move || {
        !payload.get()
            && !section.with(|section| section.text.is_empty())
            && !row.with(|row| {
                matches!(
                    row.presentation,
                    RowPresentation::User | RowPresentation::Assistant
                )
            })
            && (style_kind != RowStyle::Child
                || row.with(|row| {
                    matches!(
                        row.activity_visual,
                        ActivityVisual::Notice | ActivityVisual::DiagnosticReport
                    )
                }))
    });
    let reading = reading_with_code_actions(
        format!("reading-{key:?}"),
        document,
        kind,
        inset_code,
        computed(move || payload.get()),
        computed(move || payload.get() && wrap.get()),
        file_host,
        image_host,
        prose,
        stream_fade,
        user_bubble,
        copy,
    );
    let images = media::image(section, None, copy);
    let title = move || section.with(|s| s.label.clone());
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .relative()
        .style_when(
            move || compact.get(),
            |s| s.modern_type(TOOL_COMMAND).gap(px(space::XXS)),
        )
        // A technical payload is a single surface: only its outside edges
        // are rounded. The toolbar/body join has neither a gap nor a radius.
        .style_when(move || payload.get(), |s| s.gap(px(0.0)))
        // Other sections retain their existing inset and source actions.
        .style_when(
            move || {
                !inset_code.get()
                    && section.with(|section| {
                        native_payload_frame(
                            &section.kind,
                            morino_ui_text::ansi::project(&section.text).is_some(),
                        )
                    })
            },
            |s| crate::message::style::style_code_box(s).p(px(space::LG)),
        )
        .style_when(
            move || {
                !compact.get()
                    && section.with(|section| section.presentation == SectionPresentation::Inset)
            },
            |s| s.pl(px(space::SM)),
        )
        .child(
            when(payload, move || {
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(space::XS))
                    .px(px(space::SM))
                    .py(px(space::XXS))
                    .bg(style::color(ColorRole::Chrome))
                    .style_when(
                        move || !compact.get(),
                        |s| {
                            s.rounded_t(px(CODE))
                                .style_when(style::is_touch_layout, |s| {
                                    s.border_curve(BorderCurve::Continuous)
                                })
                        },
                    )
                    .child(
                        text(move || {
                            let title = title();
                            if title.is_empty() {
                                copy.with(|i| {
                                    i.borrow_mut().tr_ref(
                                        crate::i18n::SessionsMessage::SessionPayloadCode,
                                        &[],
                                    )
                                })
                            } else {
                                title
                            }
                        })
                        .modern_secondary()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .truncate(),
                    )
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .justify_end()
                            .items_center()
                            .min_w(px(0.0))
                            .max_w(nsh_core::geometry::relative(1.0))
                            .ml(auto())
                            .gap(px(space::XXS))
                            .child(payload_toggle(
                                "list",
                                crate::i18n::SessionsMessage::SessionPayloadWrap,
                                wrap,
                                copy,
                            ))
                            .child(when(json_switch, move || {
                                payload_toggle(
                                    "code",
                                    crate::i18n::SessionsMessage::SessionPayloadFormatted,
                                    formatted,
                                    copy,
                                )
                            }))
                            .child(section_copy(
                                section,
                                row,
                                current,
                                style_kind,
                                copy,
                                || true,
                            )),
                    )
            })
            .otherwise(move || {
                when(
                    move || !section.with(|s| s.label.is_empty()),
                    move || text(title).modern_secondary().min_w(px(0.0)),
                )
            }),
        )
        .child(
            view()
                .flex_col()
                .w_full()
                .min_w(px(0.0))
                .style_when(
                    move || payload.get(),
                    |s| {
                        s.px(px(space::SM))
                            .py(px(space::XS))
                            .bg(style::color(ColorRole::Pane))
                    },
                )
                .style_when(
                    move || payload.get() && (!compact.get() || last.get()),
                    |s| {
                        s.rounded_b(px(CODE))
                            .style_when(style::is_touch_layout, |s| {
                                s.border_curve(BorderCurve::Continuous)
                            })
                    },
                )
                .child(reading)
                .child(images),
        )
        .child(when(copy_eligible, move || {
            view()
                .flex_row()
                .w_full()
                .min_w(px(0.0))
                .justify_start()
                .child(section_copy(
                    section,
                    row,
                    current,
                    style_kind,
                    copy,
                    move || !payload.get(),
                ))
        }))
        .into_element()
}

fn payload_toggle(
    icon: &str,
    label: crate::i18n::SessionsMessage,
    value: Signal<bool>,
    copy: ViewCopy,
) -> impl IntoElement {
    let label = move || copy.with(|i| i.borrow_mut().tr_ref(label, &[]));
    morino_ui_kit::button::labeled_button(ButtonTone::Ghost, ButtonSize::Compact, icon)
        .accessibility_label(move || Some(label().into()))
        .selected(move || value.get())
        .on_press(move || value.update(|on| *on = !*on))
        .child(text(label))
}

fn section_copy(
    section: ReadSignal<Section>,
    row: ReadSignal<TranscriptRow>,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    style_kind: RowStyle,
    copy: ViewCopy,
    visible: impl Fn() -> bool + 'static,
) -> impl IntoElement {
    each(
        move || {
            if !visible()
                || (style_kind == RowStyle::Child
                    && !row.with(|row| {
                        matches!(
                            row.activity_visual,
                            ActivityVisual::Notice | ActivityVisual::DiagnosticReport
                        )
                    }))
                || row.with(|row| {
                    matches!(
                        row.presentation,
                        RowPresentation::User | RowPresentation::Assistant
                    )
                })
            {
                return Vec::new();
            }
            section.with(|section| vec![(section.key, section.text.clone())])
        },
        // Arc<str> compares raw values, not allocation identity.
        |source| source.clone(),
        move |source, _| {
            // Only the action owner changes on raw replacement. Its
            // callback never reads the section's mutable item signal.
            let (key, raw) = source.get_untracked();
            let document_key = format!("section-{key:?}");
            style::copy_action_button(true, move || {
                if current.with_untracked(|rows| copy_source_is_current(rows, key, &raw)) {
                    TextDocument::new(document_key.clone(), raw.clone().into()).copy_source();
                    true
                } else {
                    false
                }
            })
            .w(px(dimension::COMPACT_CONTROL_HEIGHT))
            .h(px(dimension::COMPACT_CONTROL_HEIGHT))
            .accessibility_label(move || {
                Some(
                    copy.with(|i18n| {
                        // Presentation follows the already-keyed owning
                        // item, not a whole-transcript search per section.
                        // Activation below still validates live source.
                        let notice = row.with(|row| row.activity_visual == ActivityVisual::Notice);
                        if notice {
                            i18n.borrow_mut().tr_ref(
                                crate::i18n::SessionsMessage::SessionSupervisorCopySection,
                                &[("section", UiValue::Text(section.with(|s| s.label.clone())))],
                            )
                        } else {
                            i18n.borrow_mut()
                                .tr_ref(crate::i18n::SessionsMessage::SubagentsCopy, &[])
                        }
                    })
                    .into(),
                )
            })
        },
    )
}

/// Only source/context changes invalidate lazy ANSI/Markdown preparation.
/// Labels, tool state, image occurrences and layout kinds remain reactive in
/// their own branches without replacing the immutable text request. NSH 0.5.1
/// computed equality is the boundary; this is owner-local, not a global cache.
#[cfg_attr(not(test), allow(dead_code))]
fn section_document(section: ReadSignal<Section>, formatted: Memo<bool>) -> Memo<TextDocument> {
    section_document_with_formatted(section, formatted, None)
}

fn section_document_with_formatted(
    section: ReadSignal<Section>,
    formatted: Memo<bool>,
    formatted_text: Option<Memo<Option<Arc<str>>>>,
) -> Memo<TextDocument> {
    let key = section.get_untracked().key;
    let display_key = format!("section-{key:?}");
    let source = computed(move || {
        if formatted.get()
            && let Some(cached) = formatted_text.and_then(|cached| cached.get())
        {
            return cached;
        }
        section.with(|section| {
            if formatted.get() {
                section.formatted.as_ref().unwrap_or(&section.text).clone()
            } else {
                section.text.clone()
            }
        })
    });
    let is_streaming = computed(move || section.with(|section| section.streaming));
    let context = computed(move || section.with(|section| section.markdown_context.clone()));
    let context_key = format!("{display_key}-context");
    let context = computed(move || {
        context.with(|context| {
            context
                .as_ref()
                .map(|source| TextDocument::new(context_key.clone(), source.clone().into()))
        })
    });
    let retained = RefCell::new(None::<TextDocument>);
    computed(move || {
        let source = source.get().into();
        let streaming = is_streaming.get();
        context.with(|context| {
            if let Some(context) = context {
                *retained.borrow_mut() = None;
                TextDocument::new_fragment(display_key.clone(), source, context)
            } else if streaming {
                let previous = retained.borrow().clone();
                let document =
                    TextDocument::new_streaming(display_key.clone(), source, previous.as_ref());
                *retained.borrow_mut() = Some(document.clone());
                document
            } else {
                if let Some(previous) = retained.borrow_mut().take()
                    && previous.source() == &source
                {
                    previous.settle();
                    return previous;
                }
                TextDocument::new(display_key.clone(), source)
            }
        })
    })
}

fn has_section_content(section: &Section) -> bool {
    !section.text.is_empty() || section.image.is_some()
}

fn copy_source_is_current(rows: &[TranscriptRow], key: SectionKey, raw: &str) -> bool {
    find_section(rows, key).is_some_and(|live| live.text.as_ref() == raw)
}

fn native_payload_frame(kind: &ReadingKind, ansi: bool) -> bool {
    matches!(kind, ReadingKind::Terminal) || (matches!(kind, ReadingKind::Code(_)) && ansi)
}

#[cfg(test)]
mod tests;

/// Keep native document updates and link routing. Code blocks use NSH's
/// built-in copy action, which writes the clipboard and shows its temporary
/// check feedback without binding state to a row slot.
#[allow(clippy::too_many_arguments)] // Keep rendering inputs and actions explicit.
fn reading_with_code_actions(
    key: String,
    document: Memo<TextDocument>,
    kind: Memo<ReadingKind>,
    compact: Memo<bool>,
    payload: Memo<bool>,
    wrap: Memo<bool>,
    file_host: Option<FileOpenHost>,
    image_host: Option<ImageSourceHost>,
    prose: Memo<bool>,
    stream_fade: Option<(Memo<bool>, bool)>,
    user_bubble: bool,
    copy: ViewCopy,
) -> AnyElement {
    let has_file_host = file_host.is_some();
    let plain = computed(move || {
        document.with(TextDocument::has_terminal_controls)
            || match kind.get() {
                ReadingKind::Terminal => true,
                ReadingKind::Plain => {
                    !has_file_host
                        || !prose.get()
                        || !document.with(|doc| {
                            doc.source()
                                .split_whitespace()
                                .any(|token| file_token(token).is_some())
                        })
                }
                _ => false,
            }
    });
    let rich_key = key.clone();
    when(plain, move || {
        // This branch can only select the adapter's plain/ANSI path, which
        // contains no rich code actions, even for ANSI in Markdown/code input.
        let native_text = {
            let key = key.clone();
            move || {
                native::reading(
                    key.clone(),
                    move || document.get(),
                    || ReadingKind::Terminal,
                    None,
                )
            }
        };
        when(move || payload.get() && !wrap.get(), {
            let native_text = native_text.clone();
            move || {
                scroll()
                    .horizontal()
                    .w_full()
                    .min_w(px(0.0))
                    .whitespace_nowrap()
                    .child(native_text())
            }
        })
        .otherwise(native_text)
    })
    .otherwise(move || {
        use nsh_base::text_view::{
            Block, CodeBlock, Document, Image, TextViewCodeAction, TextViewImageContext,
        };
        use nsh_core::element::InContext;

        #[derive(Clone)]
        struct ActiveImage(u64, ImageRequest);
        impl PartialEq for ActiveImage {
            fn eq(&self, other: &Self) -> bool {
                self.0 == other.0
            }
        }

        let file_host = file_host.clone();
        let render_image_host = image_host.clone();
        let press_image_host = image_host.clone();
        let render_key = rich_key.clone();
        let viewer_key = rich_key.clone();
        let active_image = signal_with(None::<ActiveImage>, SignalEquals::Never);
        let next_image_seq = Cell::new(0_u64);
        let fade_owner = Owner::current();
        let stream_fade = stream_fade.map(|(streaming, allow_initial)| {
            let cell = Rc::new(OnceCell::new());
            if allow_initial || streaming.get_untracked() {
                let _ = cell.set(stream_fade::StreamFade::new());
            }
            (cell, streaming, allow_initial, fade_owner)
        });
        // Code participants never parse their source as Markdown, even for
        // the initial builder value. The live property below owns the document.
        let text = morino_ui_text::markdown::prepare("".into())
            .render(&rich_key, file_host.clone())
            .document(move || {
                let kind = kind.get();
                let fade = stream_fade
                    .as_ref()
                    .filter(|_| kind == ReadingKind::Markdown && prose.get() && !compact.get());
                if fade.is_none()
                    && let Some((cell, _, _, _)) = &stream_fade
                    && let Some(fade) = cell.get()
                {
                    fade.borrow_mut().stop_timer();
                }
                Some(document.with(|document| match kind {
                    ReadingKind::Code(language) => {
                        let mut code = CodeBlock::new(language, document.source().to_string());
                        code.wrap = wrap.get();
                        Document::new(vec![Block::CodeBlock(code)])
                    }
                    ReadingKind::Plain => reading::file_links::plain_file_links(document.source()),
                    _ => {
                        let mut projected = document.prepared_markdown().document().clone();
                        if has_file_host {
                            reading::file_links::link_files(&mut projected);
                        }
                        if let Some((cell, streaming, allow_initial, owner)) = fade {
                            let is_streaming = streaming.get();
                            if *allow_initial || is_streaming || cell.get().is_some() {
                                let fade =
                                    cell.get_or_init(|| owner.run(stream_fade::StreamFade::new));
                                fade.borrow_mut().project(
                                    projected,
                                    is_streaming,
                                    *allow_initial,
                                    ColorRole::Body,
                                )
                            } else {
                                projected
                            }
                        } else {
                            projected
                        }
                    }
                }))
            })
            .table_scrollbar(true)
            .code_block_actions(move || {
                if compact.get() {
                    return Vec::new();
                }
                let label = copy.with(|i18n| {
                    i18n.borrow_mut()
                        .tr_ref(crate::i18n::SessionsMessage::SessionCopyCode, &[])
                });
                vec![TextViewCodeAction::new("copy").with_label(label)]
            })
            .render_image(
                move |InContext(image_node, _): &InContext<Image, TextViewImageContext>| {
                    image::mount_document_image(
                        format!("{render_key}-doc-img-{}", image_node.src),
                        image_node,
                        render_image_host.as_ref(),
                        move || media::image_labels(copy),
                    )
                },
            )
            .on_image_press(move |pressed: &Image| {
                let request = press_image_host
                    .as_ref()
                    .and_then(|host| host.cached_request(&pressed.src, &pressed.alt))
                    .or_else(|| {
                        morino_ui_text::markdown::decode_data_image_uri(&pressed.src, &pressed.alt)
                            .and_then(Result::ok)
                    });
                if let Some(request) = request {
                    let seq = next_image_seq.get().wrapping_add(1);
                    next_image_seq.set(seq);
                    active_image.set(Some(ActiveImage(seq, request)));
                }
            })
            .styles(move || reading::styles_in_context(compact.get(), user_bubble));
        view()
            .flex_col()
            .w_full()
            .min_w(px(0.0))
            .child(text)
            .child(each(
                move || active_image.get().into_iter().collect::<Vec<_>>(),
                |item| item.0,
                move |item, _| {
                    let ActiveImage(seq, request) = item.get_untracked();
                    image::mount_viewer(
                        format!("{viewer_key}-inline-image-{seq}"),
                        request,
                        move || media::image_labels(copy),
                        move || active_image.set(None),
                    )
                },
            ))
    })
    .into_element()
}
