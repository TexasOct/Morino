//! Window-scoped toast presentation. The host injects the current rows and timing policy.
use std::{cell::RefCell, hash::Hash, rc::Rc, time::Duration};

use nsh_base::{
    Anchor, SwipeDirection, ToastStackState, ToastTransitionStatus, toast, toast_stack,
};
use nsh_core::{PointerEvents, prelude::*};
use octarium_i18n::{I18n, message::UiText};
use octarium_ui_theme::{
    design::FeedbackLevel,
    style::{self, ModernStyled, space},
};

#[derive(Clone)]
pub struct ToastAction {
    pub label: UiText,
    pub enabled: Rc<dyn Fn() -> bool>,
    pub invoke: Rc<dyn Fn()>,
}

impl PartialEq for ToastAction {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && Rc::ptr_eq(&self.enabled, &other.enabled)
            && Rc::ptr_eq(&self.invoke, &other.invoke)
    }
}

#[derive(Clone, PartialEq)]
pub struct ToastContent {
    pub level: FeedbackLevel,
    pub message: UiText,
    pub detail: Option<UiText>,
    pub action: Option<ToastAction>,
}

/// Mount one stack in the current window. Deliver rows in paint order; `tick`
/// advances the host queue, returning whether the stack needs a new snapshot.
pub fn host<K: Copy + Eq + Hash + 'static>(
    revision: Signal<u64>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    rows: impl Fn() -> Vec<(K, ToastContent, ToastTransitionStatus)> + 'static,
    tick: impl Fn(bool) -> bool + 'static,
    dismiss: impl Fn(K) + Clone + 'static,
) -> impl IntoElement {
    let shown = signal(Vec::new());
    let lease = octarium_ui_theme::occlusion::Lease::focus_only();
    effect(move || lease.set(shown.with(|items| !items.is_empty())));
    let state = ToastStackState::new();
    let regional = use_context::<octarium_ui_theme::occlusion::CoverageObserver>().is_some();
    let hovered = signal(false);
    // Retain authored text; even already-mounted toasts follow locale changes.
    let render = move |text: &UiText| copy.with(|i18n| i18n.borrow_mut().render(text));
    let rows = stored(rows);
    let sync = move || shown.set(rows.with(|rows| rows()));
    effect(move || {
        revision.get();
        sync();
    });
    set_interval(Duration::from_millis(50), move || {
        if tick(if regional {
            hovered.get()
        } else {
            state.is_expanded()
        }) {
            sync();
        }
    });
    // Anchor to the window content, not to a popup coordinate that can flip
    // or be resolved against the invisible application root.
    view()
        .test_id("global-toast-host")
        .absolute()
        .left(px(space::LG))
        .right(px(space::LG))
        .bottom(px(space::LG))
        .z_index(60)
        .flex_row()
        .justify_end()
        .pointer_events(PointerEvents::BoxNone)
        .child({
            let dismiss = dismiss.clone();
            let items = each(
                shown,
                |(id, _, _)| *id,
                move |item, _| {
                    let dismiss = dismiss.clone();
                    toast()
                        .transition_status(move || item.get().2)
                        .accessibility_label(move || {
                            let content = item.get().1;
                            let mut label =
                                format!("{}: {}", content.level.label(), render(&content.message));
                            if let Some(detail) = content.detail {
                                label.push('\n');
                                label.push_str(&render(&detail));
                            }
                            Some(label.into())
                        })
                        .swipe_direction(move || {
                            // Swiping is the toast's own pointer gesture: it has
                            // always claimed its touches, so a press over a native
                            // slot reaches it through the coverage hole. Only an
                            // actionable toast keeps its place for its recovery.
                            item.get()
                                .1
                                .action
                                .is_none()
                                .then_some(SwipeDirection::Right)
                        })
                        .on_dismiss_request(move || {
                            if item.get().1.action.is_none() {
                                dismiss(item.get().0);
                                sync();
                            }
                        })
                        .modern_overlay_card()
                        .p(px(space::MD))
                        .flex_col()
                        .gap(px(space::SM))
                        .border_color(move || style::color(item.get().1.level.color()))
                        .child(
                            view()
                                .flex_row()
                                .items_start()
                                .gap(px(space::SM))
                                .child(dynamic(move || {
                                    let level = item.get().1.level;
                                    style::icon(level.icon())
                                        .test_id(match level {
                                            FeedbackLevel::Error => "toast-level-error",
                                            FeedbackLevel::Warning => "toast-level-warning",
                                            FeedbackLevel::Info => "toast-level-info",
                                        })
                                        .w(px(18.0))
                                        .h(px(18.0))
                                        .flex_none()
                                        .text_color(style::color(level.color()))
                                }))
                                .child(
                                    text(move || render(&item.get().1.message))
                                        .flex_1()
                                        .min_w(px(0.0)),
                                ),
                        )
                        .child(dynamic(move || match item.get().1.detail {
                            Some(detail) => text(render(&detail)).modern_secondary().into_element(),
                            None => view().into_element(),
                        }))
                        .child(dynamic(move || match item.get().1.action {
                            Some(action) => {
                                let enabled = action.enabled;
                                let invoke = action.invoke;
                                octarium_ui_component::button::labeled_button(
                                    octarium_ui_component::button::ButtonTone::Secondary,
                                    octarium_ui_component::button::ButtonSize::Default,
                                    "refresh-cw",
                                )
                                .accessibility_label({
                                    let label = action.label.clone();
                                    move || Some(render(&label).into())
                                })
                                .disabled(move || !enabled())
                                .on_press(move || invoke())
                                .child(text(move || render(&action.label)))
                                .into_element()
                            }
                            None => view().into_element(),
                        }))
                },
            );
            if regional {
                // NSH's stock stack animates with private transforms, which
                // ElementRef measurements cannot observe. Keep GPUI's real
                // input/paint coverage identical to this normal-flow column.
                view()
                    .element_ref(&octarium_ui_theme::occlusion::region(move || {
                        shown.with(|items| !items.is_empty())
                    }))
                    .flex_col()
                    .gap(px(space::SM))
                    .w(px(340.0))
                    .max_w(percentage(1.0))
                    .on_mouse_enter(move |_: &MouseEvent| {
                        hovered.set(true);
                    })
                    .on_mouse_leave(move |_: &MouseEvent| {
                        hovered.set(false);
                    })
                    .child(items)
                    .into_element()
            } else {
                toast_stack()
                    .placement(Anchor::BottomRight)
                    .state(state)
                    .close_on_escape(false)
                    .w(px(340.0))
                    .max_w(percentage(1.0))
                    .child(items)
                    .into_element()
            }
        })
}
