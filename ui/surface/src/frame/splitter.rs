//! Shared split divider with pointer, keyboard and accessibility interaction.
//!
//! The host owns admission and applies the proposed ratio to its tiling; this
//! module only turns gestures into a clamped ratio.

use std::rc::Rc;

use nsh_base::resize_handle;
use nsh_core::{AccessibilityActionDef, AccessibilityValue, geometry::Axis, prelude::*};
use octarium_ui_kit::style::{self, ColorRole, dimension, motion};

/// Size bounds shared by split projections and their resize controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeLimits {
    min: f32,
    max: f32,
}

impl ResizeLimits {
    pub const fn new(min: f32, max: f32) -> Self {
        assert!(min.is_finite() && max.is_finite() && min <= max);
        Self { min, max }
    }

    pub const fn min(self) -> f32 {
        self.min
    }

    pub const fn max(self) -> f32 {
        self.max
    }

    pub fn clamp(self, size: f32) -> f32 {
        size.clamp(self.min, self.max)
    }
}

const RATIO_LIMITS: ResizeLimits = ResizeLimits::new(0.0, 1.0);

// Pointer reach into each tile; independent of the painted divider and layout gap.
const TILE_DIVIDER_HIT_PADDING: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitterLayout {
    /// Grip bounds in the Frame: x, y, width, height.
    pub bounds: [f32; 4],
    /// Displayed ratio, after any host layout constraints.
    pub ratio: f32,
    /// Split's parent extent along its axis, excluding the divider gap.
    pub available: f32,
}

/// Mount in a stable keyed scope for one split. The host owns admission and
/// applying the proposed ratio to its layout; the axis stays fixed per key.
pub fn splitter(
    axis: Axis,
    layout: Memo<SplitterLayout>,
    blocked: Memo<bool>,
    label: impl Fn() -> String + 'static,
    resize: impl Fn(f32) + 'static,
) -> impl IntoElement {
    build_splitter(axis, layout, blocked, label, resize, None::<fn()>)
}

/// The same interactive grip with a one-point resting divider.
pub fn hairline_splitter(
    axis: Axis,
    layout: Memo<SplitterLayout>,
    blocked: Memo<bool>,
    label: impl Fn() -> String + 'static,
    reset: impl Fn() + 'static,
    resize: impl Fn(f32) + 'static,
) -> impl IntoElement {
    build_splitter(axis, layout, blocked, label, resize, Some(reset))
}

fn build_splitter(
    axis: Axis,
    layout: Memo<SplitterLayout>,
    blocked: Memo<bool>,
    label: impl Fn() -> String + 'static,
    resize: impl Fn(f32) + 'static,
    reset: Option<impl Fn() + 'static>,
) -> impl IntoElement {
    let hairline = reset.is_some();
    let gesture = signal(Gesture::default());
    let resize = Rc::new(resize);
    let drag_resize = resize.clone();
    // The wide grip is invisible; only the stroke answers with a thicker line,
    // so a state change never paints the whole reach.
    let hovered = signal(false);
    let dragged = signal(false);
    let start = move || {
        if !blocked.get_untracked() {
            let current = layout.get_untracked();
            gesture.update(|g| g.begin(current.ratio, current.available));
            dragged.set(true);
        }
    };
    let update = move |offset: f32, finish: bool| {
        if finish {
            dragged.set(false);
        }
        let mut current = gesture.get_untracked();
        let value = if finish {
            current.finish(offset, !blocked.get_untracked())
        } else {
            current.moved(offset, !blocked.get_untracked())
        };
        gesture.set(current);
        if let Some(value) = value {
            drag_resize(RATIO_LIMITS.clamp(value));
        }
    };
    let drag_move = update.clone();
    let step = move |delta: f32| {
        if !blocked.get_untracked() {
            resize(RATIO_LIMITS.clamp(layout.get_untracked().ratio + delta));
        }
    };
    let focus = element_ref();
    let focused = signal(false);
    focus.on_focus_in(move || focused.set(true));
    focus.on_focus_out(move || focused.set(false));
    effect(move || {
        if blocked.get() {
            hovered.set(false);
            dragged.set(false);
        }
    });
    let key_step = step.clone();
    effect(move || {
        if focused.get() && !blocked.get() {
            for (key, delta) in match axis {
                Axis::Horizontal => [
                    ("left", -dimension::TILE_RATIO_STEP),
                    ("right", dimension::TILE_RATIO_STEP),
                ],
                Axis::Vertical => [
                    ("up", -dimension::TILE_RATIO_STEP),
                    ("down", dimension::TILE_RATIO_STEP),
                ],
            } {
                let step = key_step.clone();
                nsh_core::element::on_key_with(
                    key,
                    nsh_core::element::KeyOptions {
                        // Native focus changes before the engine can
                        // retire this binding on Blur. Never steal the
                        // editor's caret/selection keys in that gap.
                        when: nsh_core::keymap::When::NotEditing,
                        repeat: true,
                        ..Default::default()
                    },
                    move |_| step(delta),
                );
            }
        }
    });
    // A tiled divider paints one point, but its grip must be a target the
    // pointer can find: the band is centered on the stroke and the layout gap
    // still comes from the host's bounds.
    let pad = if hairline {
        0.0
    } else {
        TILE_DIVIDER_HIT_PADDING
    };
    let column = axis == Axis::Horizontal;
    // Grip size: the painted stroke plus the pointer's reach on both sides.
    let grip = move || {
        let bounds = layout.get().bounds;
        (
            bounds[2] + if column { 2.0 * pad } else { 0.0 },
            bounds[3] + if column { 0.0 } else { 2.0 * pad },
        )
    };
    let active_handle = move || hovered.get() || dragged.get() || focused.get();
    let handle_thickness = dimension::SPLITTER_HANDLE_THICKNESS;
    style::resize_target()
        // Keyboard focus is the one state that marks the reach: a pointer needs
        // no halo, it sees the Dia handle pill light up under it.
        .focus_visible(|s| s.bg(style::tint(ColorRole::Focus, 0.15)))
        // Layout inhibition protects the input, not the divider's appearance.
        .disabled_style(|s| s.opacity(1.0))
        .element_ref(&focus)
        .absolute()
        .left(move || px(layout.get().bounds[0] - if column { pad } else { 0.0 }))
        .top(move || px(layout.get().bounds[1] - if column { 0.0 } else { pad }))
        .w(move || px(grip().0))
        .h(move || px(grip().1))
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
        .on_press(move |event: &nsh_core::element::PressEvent| {
            if event.clicks == 2
                && !blocked.get_untracked()
                && let Some(reset) = &reset
            {
                reset();
            }
        })
        .child(
            // Centered hairline separating tiled panes at rest.
            view()
                .absolute()
                .left(move || {
                    px(if column {
                        (grip().0 - dimension::BORDER).max(0.0) / 2.0
                    } else {
                        0.0
                    })
                })
                .top(move || {
                    px(if column {
                        0.0
                    } else {
                        (grip().1 - dimension::BORDER).max(0.0) / 2.0
                    })
                })
                .w(move || px(if column { dimension::BORDER } else { grip().0 }))
                .h(move || px(if column { grip().1 } else { dimension::BORDER }))
                .pointer_events(nsh_core::PointerEvents::None)
                .bg(style::line_border()),
        )
        .child(
            // Centered Dia handle pill: fades in on hover/drag/focus without animating geometry.
            view()
                .absolute()
                .left(move || {
                    let g = grip();
                    px(if column {
                        (g.0 - handle_thickness).max(0.0) / 2.0
                    } else {
                        let len = dimension::SPLITTER_HANDLE_LENGTH.min(g.0);
                        (g.0 - len).max(0.0) / 2.0
                    })
                })
                .top(move || {
                    let g = grip();
                    px(if column {
                        let len = dimension::SPLITTER_HANDLE_LENGTH.min(g.1);
                        (g.1 - len).max(0.0) / 2.0
                    } else {
                        (g.1 - handle_thickness).max(0.0) / 2.0
                    })
                })
                .w(move || {
                    let g = grip();
                    px(if column {
                        handle_thickness
                    } else {
                        dimension::SPLITTER_HANDLE_LENGTH.min(g.0)
                    })
                })
                .h(move || {
                    let g = grip();
                    px(if column {
                        dimension::SPLITTER_HANDLE_LENGTH.min(g.1)
                    } else {
                        handle_thickness
                    })
                })
                .rounded_full()
                .pointer_events(nsh_core::PointerEvents::None)
                .bg(move || {
                    if active_handle() {
                        style::color(ColorRole::Accent).into()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .style_when(
                    || !reduce_motion(),
                    |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                ),
        )
        .z_index(4)
        .focusable(true)
        .disabled(move || blocked.get())
        .optional_label(move || Some(label().into()))
        .accessibility_value(move || {
            Some(AccessibilityValue {
                min: Some(RATIO_LIMITS.min() * 100.0),
                max: Some(RATIO_LIMITS.max() * 100.0),
                now: Some(layout.get().ratio * 100.0),
                ..Default::default()
            })
        })
        .accessibility_actions(vec![
            AccessibilityActionDef {
                name: "increment".into(),
                label: None,
            },
            AccessibilityActionDef {
                name: "decrement".into(),
                label: None,
            },
        ])
        .on_accessibility_action(move |action: &str| match action {
            "increment" => step(dimension::TILE_RATIO_STEP),
            "decrement" => step(-dimension::TILE_RATIO_STEP),
            _ => {}
        })
        .child(
            resize_handle()
                .element_ref(&octarium_ui_kit::occlusion::region(move || !blocked.get()))
                .axis(axis)
                // Fill the grip: the responder, not just its stroke, is the target.
                .map(|handle| match (hairline, axis) {
                    (false, Axis::Horizontal) => handle.left(px(0.0)).w(move || px(grip().0)),
                    (false, Axis::Vertical) => handle.top(px(0.0)).h(move || px(grip().1)),
                    (true, _) => handle,
                })
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .on_drag_start(start)
                .on_drag_move(move |offset: &Points| drag_move(offset.0, false))
                .on_drag_end(move |offset: &Points| update(offset.0, true)),
        )
}

/// Offset is native total movement from press, never accumulated per move.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gesture {
    origin: Option<(f32, f32)>,
    admitted: Option<f32>,
}

impl Gesture {
    fn begin(&mut self, ratio: f32, available: f32) {
        if available.is_finite() && available > 0.0 {
            self.origin = Some((ratio, available));
            self.admitted = Some(ratio);
        }
    }

    fn moved(&mut self, offset: f32, allowed: bool) -> Option<f32> {
        // Once marked text interrupts this drag, later unmarking must not resume
        // a stale native gesture with its original offset.
        if !allowed {
            self.origin = None;
        }
        if allowed
            && offset.is_finite()
            && let Some((ratio, extent)) = self.origin
        {
            self.admitted = Some(RATIO_LIMITS.clamp(ratio + offset / extent));
        }
        self.admitted
    }

    fn finish(&mut self, offset: f32, allowed: bool) -> Option<f32> {
        let value = self.moved(offset, allowed);
        self.origin = None;
        self.admitted = None;
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{Gesture, RATIO_LIMITS, ResizeLimits};

    #[test]
    fn limits_clamp() {
        let limits = ResizeLimits::new(0.2, 0.8);
        assert_eq!(limits.clamp(0.1), 0.2);
        assert_eq!(limits.clamp(0.5), 0.5);
        assert_eq!(limits.clamp(0.9), 0.8);
        assert_eq!(RATIO_LIMITS.clamp(-1.0), 0.0);
    }

    #[test]
    fn a_gesture_is_total_offset_over_the_origin_extent() {
        let mut gesture = Gesture::default();
        gesture.begin(0.5, 1000.0);
        assert_eq!(gesture.moved(100.0, true), Some(0.6));
        assert_eq!(gesture.moved(200.0, true), Some(0.7));
        assert_eq!(gesture.moved(200.0, false), Some(0.7));
        assert_eq!(
            gesture.finish(300.0, true),
            Some(0.7),
            "a blocked drag keeps its last admitted value"
        );
        assert_eq!(
            gesture.moved(1.0, true),
            None,
            "finishing clears the gesture"
        );
        gesture.begin(0.5, 0.0);
        assert_eq!(gesture.moved(100.0, true), None, "no extent, no gesture");
    }
}
