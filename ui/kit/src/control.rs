//! Unified switch, slider, and segmented control track primitives.

use std::rc::Rc;

use nsh_base::{SliderElement, SwitchElement};
use nsh_core::{LayoutCurve, LayoutTransition, prelude::*};

use crate::style::{self, ColorRole, ModernStyled, dimension, motion, shape, space, state};

/// Styled switch with reverse label-first row layout, pill track, and thumb.
pub fn switch(
    checked: impl Fn() -> bool + Copy + 'static,
    disabled: impl Fn() -> bool + 'static,
    label: impl Fn() -> String + 'static,
    on_change: impl Fn(bool) + 'static,
) -> SwitchElement {
    nsh_base::switch()
        .checked(checked)
        .disabled(disabled)
        .accessibility_label(move || Some(label().into()))
        .flex_row_reverse()
        .w_full()
        .justify_between()
        .items_center()
        .gap(px(space::MD))
        .py(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.min_h(|| px(style::mobile_touch_target()))
        })
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)

        .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
        .track_class("w-9 h-5 rounded-full p-0.5")
        .track_style(move |s| {
            s.bg(move || {
                style::color(if checked() {
                    ColorRole::Accent
                } else {
                    ColorRole::ComposerBorder
                })
            })
            .style_when(
                || !reduce_motion(),
                |s| {
                    s.transition_colors()
                        .duration(motion::FEEDBACK_MS)
                        .ease_out()
                },
            )
        })
        .thumb_class(move || {
            Some(SharedString::from(if reduce_motion() {
                "w-4 h-4 rounded-full checked:translate-x-4"
            } else {
                "w-4 h-4 rounded-full checked:translate-x-4 origin-left checked:origin-right active:scale-x-115"
            }))
        })
        .thumb_style(move |s| {
            s.bg(move || {
                style::color(if checked() {
                    ColorRole::OnAccent
                } else {
                    ColorRole::ControlThumb
                })
            })
            .shadow(style::selected_row_shadows())
            .style_when(
                || !reduce_motion(),
                |s| {
                    s.transition_transform()
                        .duration(motion::FEEDBACK_MS)
                        .ease_bezier(0.22, 1.0, 0.36, 1.0)
                },
            )
        })
        .on_change(move |next: &bool| on_change(*next))
}

/// Styled horizontal slider track, active range, and circular thumb.
pub fn slider_bar() -> SliderElement {
    nsh_base::slider()
        .flex_1()
        .min_w(px(0.0))
        .disabled_style(|s| s.opacity(1.0_f32))
        .track_class("h-8 justify-center mx-2")
        .indicator_class("h-1 rounded-full")
        .indicator_style(|s| s.bg(style::color(ColorRole::Border)))
        .range_class("rounded-full")
        .range_style(|s| s.bg(style::color(ColorRole::Accent)))
        .thumb_class(move || {
            Some(SharedString::from(if reduce_motion() {
                "size-4 rounded-full"
            } else {
                "size-4 rounded-full hover:scale-110 active:scale-115 data-dragging:scale-115"
            }))
        })
        .thumb_style(|s| {
            s.bg(style::color(ColorRole::ControlThumb))
                .shadow(style::selected_row_shadows())
                .style_when(
                    || !reduce_motion(),
                    |s| {
                        s.transition_transform()
                            .duration(motion::FEEDBACK_MS)
                            .ease_bezier(0.22, 1.0, 0.36, 1.0)
                    },
                )
        })
}

/// Unified recessed track container for segmented options.
pub fn segmented_track() -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(dimension::SEGMENTED_GROUP_GAP))
        .p(px(dimension::SEGMENTED_TRACK_INSET))
        .adaptive_rounded(shape::SEGMENTED_TRACK, shape::MOBILE_SEGMENTED_TRACK)
        .bg(style::tile_surface())
}

/// One option inside [`segmented_toggle`].
pub struct SegmentedOption {
    pub icon: &'static str,
    pub label: Rc<dyn Fn() -> String>,
    pub test_id: &'static str,
}

/// Two-or-more option segmented control with a spring-animated sliding indicator.
/// `blocked` represents transient input guards (such as IME composition) and
/// never dims the control; `unavailable` represents genuine disabled state.
pub fn segmented_toggle(
    options: Vec<SegmentedOption>,
    active_index: impl Fn() -> usize + Copy + 'static,
    blocked: impl Fn() -> bool + Copy + 'static,
    unavailable: impl Fn() -> bool + Copy + 'static,
    on_select: impl Fn(usize) + Copy + 'static,
    track_test_id: &'static str,
) -> View {
    let count = options.len();
    let segment_frames = signal(vec![None::<(f32, f32)>; count]);
    let indicator_frame = computed(move || {
        let active = active_index();
        segment_frames.with(|frames| frames.get(active).copied().flatten())
    });
    let mut track = view()
        .relative()
        .flex_row()
        .flex_none()
        .items_stretch()
        .gap(px(dimension::SEGMENTED_GROUP_GAP))
        .p(px(dimension::SEGMENTED_TRACK_INSET))
        .rounded_full()
        .border(px(0.5))
        .border_color(style::line_border())
        .bg(style::wash_surface())
        .shadow(style::glass_pill_shadows())
        .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
        .test_id(track_test_id)
        .child(
            view()
                .absolute()
                .top(px(dimension::SEGMENTED_TRACK_INSET))
                .bottom(px(dimension::SEGMENTED_TRACK_INSET))
                .left(move || px(indicator_frame.get().map_or(0.0, |(left, _)| left)))
                .w(move || px(indicator_frame.get().map_or(0.0, |(_, width)| width)))
                .rounded_full()
                .bg(style::color(ColorRole::SelectedRow))
                .shadow(style::glass_lifted_shadows())
                .style_when(dark, |s| s.shadow(style::glass_lifted_shadows_for(true)))
                .style_when(move || indicator_frame.get().is_none(), |s| s.opacity(0.0))
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true),
        );
    for (index, option) in options.into_iter().enumerate() {
        let label = option.label.clone();
        let text_label = option.label;
        track = track.child(
            style::sliding_segment(option.icon)
                // Reset `sliding_segment`'s `flex_1()` zero basis before locking intrinsic width.
                .flex_auto()
                .flex_none()
                .rounded_full()
                .test_id(option.test_id)
                .selected(move || active_index() == index)
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(unavailable(), 1.0))
                })
                .disabled(move || blocked() || unavailable())
                .accessibility_label(move || Some(label().into()))
                .on_layout(move |bounds: &Bounds<Points>| {
                    let rect = (bounds.origin.x.0, bounds.size.width.0);
                    let changed = segment_frames
                        .with_untracked(|frames| frames.get(index).copied() != Some(Some(rect)));
                    if changed {
                        segment_frames.update(|frames| {
                            if let Some(slot) = frames.get_mut(index) {
                                *slot = Some(rect);
                            }
                        });
                    }
                })
                .on_press(move || {
                    if !blocked() && !unavailable() {
                        if !reduce_motion() && active_index() != index {
                            animate_layout(nsh_core::LayoutAnimation {
                                update: Some(LayoutTransition::new(
                                    LayoutCurve::FittedSpring {
                                        damping_ratio: motion::TAB_INDICATOR_DAMPING,
                                    },
                                    motion::TAB_INDICATOR_MS,
                                )),
                                ..nsh_core::LayoutAnimation::default()
                            });
                        }
                        on_select(index);
                    }
                })
                .child(text(move || text_label()).flex_none()),
        );
    }
    track
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use nsh_core::{ApproxTextEngine, Core, MountItem, element::Root};

    use super::*;

    #[component]
    fn ToggleFixture() -> impl IntoElement {
        let active = signal(0_usize);
        view().flex_row().child(segmented_toggle(
            vec![
                SegmentedOption {
                    icon: "sun",
                    label: Rc::new(|| "Light".to_owned()),
                    test_id: "toggle-opt-0",
                },
                SegmentedOption {
                    icon: "moon",
                    label: Rc::new(|| "Dark".to_owned()),
                    test_id: "toggle-opt-1",
                },
            ],
            move || active.get(),
            || false,
            || false,
            move |index| active.set(index),
            "toggle-track",
        ))
    }

    #[test]
    fn segmented_toggle_lays_out_non_overlapping_intrinsic_options() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(480.0), Points(120.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<ToggleFixture>(|| ()));
        let mut markers = HashMap::new();
        for _ in 0..4 {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let MountItem::ViewProps { id, props } = item
                        && let Some(test_id) = props.test_id
                    {
                        markers.insert(test_id.to_string(), id);
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                if let nsh_core::element::JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } = event
                {
                    core.component_layout(host, id, &listener, frame);
                }
            }
            core.run_component_tasks();
        }
        let track = core.measure(markers["toggle-track"]).unwrap();
        let opt0 = core.measure(markers["toggle-opt-0"]).unwrap();
        let opt1 = core.measure(markers["toggle-opt-1"]).unwrap();
        assert!(opt0.frame.size.width.0 >= 40.0, "opt0={opt0:?}");
        assert!(opt1.frame.size.width.0 >= 40.0, "opt1={opt1:?}");
        assert!(opt0.frame.size.height.0 > 0.0, "opt0={opt0:?}");
        assert!(opt1.frame.size.height.0 > 0.0, "opt1={opt1:?}");
        assert!(
            opt0.page.x.0 + opt0.frame.size.width.0 <= opt1.page.x.0 + 0.1,
            "options overlap: opt0={opt0:?}, opt1={opt1:?}"
        );
        assert!(
            track.frame.size.width.0
                >= opt0.frame.size.width.0
                    + opt1.frame.size.width.0
                    + dimension::SEGMENTED_TRACK_INSET * 2.0
                    - 0.1,
            "track too narrow: track={track:?}, opt0={opt0:?}, opt1={opt1:?}"
        );
    }
}
