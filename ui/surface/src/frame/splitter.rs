//! Shared split divider with pointer, keyboard and accessibility interaction.
//!
//! The host owns admission and applies the proposed ratio to its tiling; this
//! module only turns gestures into a clamped ratio.

use std::rc::Rc;

use nsh_base::resize_handle;
use nsh_core::{AccessibilityActionDef, AccessibilityValue, geometry::Axis, prelude::*};
use octarium_i18n::{I18n, message::MessageId};
use octarium_ui_kit::{
    menu::{menu_separator, reactive_menu_item},
    occlusion::{context_menu, modal as occlusion_modal},
    style::{self, ColorRole, ModernStyled, dimension},
};
use std::cell::RefCell;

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

/// Bar-free divider inside the 6pt card gutter: double-click equalizes,
/// right-click flips split direction or swaps child subtrees.
#[allow(clippy::too_many_arguments)]
pub fn pane_splitter(
    axis: Axis,
    layout: Memo<SplitterLayout>,
    limits: Memo<ResizeLimits>,
    blocked: Memo<bool>,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    label: impl Fn() -> String + 'static,
    reset: impl Fn() + 'static,
    resize: impl Fn(f32) + 'static,
    flip: impl Fn() + 'static,
    swap: impl Fn() + 'static,
    equalize: impl Fn() + 'static,
) -> impl IntoElement {
    let reset_menu = Rc::new(reset);
    let reset_grip = reset_menu.clone();
    let grip = build_splitter(
        axis,
        layout,
        limits,
        blocked,
        label,
        resize,
        Some(move || reset_grip()),
        true,
    );
    context_menu(|_| {})
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .popup_style(|s| s.modern_menu_card())
        .trigger(grip)
        .child(when(|| true, occlusion_modal))
        .child(
            reactive_menu_item(Some("refresh-cw"), move || {
                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceFlipSplit, &[]))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .on_select(flip),
        )
        .child(
            reactive_menu_item(Some("replace"), move || {
                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSwapPanes, &[]))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .on_select(swap),
        )
        .child(menu_separator())
        .child(
            reactive_menu_item(Some("layout-dashboard"), move || {
                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceEqualizeSplits, &[]))
            })
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .on_select(move || {
                reset_menu();
                equalize();
            }),
        )
}

/// The same interactive grip with a bar-free resting gutter.
pub fn hairline_splitter(
    axis: Axis,
    layout: Memo<SplitterLayout>,
    blocked: Memo<bool>,
    label: impl Fn() -> String + 'static,
    reset: impl Fn() + 'static,
    resize: impl Fn(f32) + 'static,
) -> impl IntoElement {
    build_splitter(
        axis,
        layout,
        computed(|| RATIO_LIMITS),
        blocked,
        label,
        resize,
        Some(reset),
        true,
    )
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
    build_splitter(
        axis,
        layout,
        computed(|| RATIO_LIMITS),
        blocked,
        label,
        resize,
        None::<fn()>,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_splitter(
    axis: Axis,
    layout: Memo<SplitterLayout>,
    limits: Memo<ResizeLimits>,
    blocked: Memo<bool>,
    label: impl Fn() -> String + 'static,
    resize: impl Fn(f32) + 'static,
    reset: Option<impl Fn() + 'static>,
    gutter: bool,
) -> View {
    let gesture = signal(Gesture::default());
    let resize = Rc::new(resize);
    let drag_resize = resize.clone();
    let start = move || {
        if !blocked.get_untracked() {
            let current = layout.get_untracked();
            gesture.update(|g| g.begin(current.ratio, current.available));
        }
    };
    let update = move |offset: f32, finish: bool| {
        let mut current = gesture.get_untracked();
        let value = if finish {
            current.finish(offset, !blocked.get_untracked())
        } else {
            current.moved(offset, !blocked.get_untracked())
        };
        gesture.set(current);
        if let Some(value) = value {
            drag_resize(limits.get_untracked().clamp(value));
        }
    };
    let drag_move = update.clone();
    let step = move |delta: f32| {
        if !blocked.get_untracked() {
            resize(
                limits
                    .get_untracked()
                    .clamp(layout.get_untracked().ratio + delta),
            );
        }
    };
    let focus = element_ref();
    let focused = signal(false);
    focus.on_focus_in(move || focused.set(true));
    focus.on_focus_out(move || focused.set(false));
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
    // Keep pointer hover and drag completely free of highlight bars;
    // rounded floating pane cards across the 6pt gutter carry the visual separation.
    let pad = if gutter {
        2.0
    } else {
        TILE_DIVIDER_HIT_PADDING
    };
    let column = axis == Axis::Horizontal;
    let grip = move || {
        let bounds = layout.get().bounds;
        (
            bounds[2] + if column { 2.0 * pad } else { 0.0 },
            bounds[3] + if column { 0.0 } else { 2.0 * pad },
        )
    };
    style::resize_target()
        // Keyboard focus is the one state that marks the reach; pointer hover
        // and drag keep the boundary free of pill highlight chrome.
        .focus_visible(|s| s.bg(style::tint(ColorRole::Focus, 0.15)))
        // Layout inhibition protects the input, not the divider's appearance.
        .disabled_style(|s| s.opacity(1.0))
        .element_ref(&focus)
        .absolute()
        .left(move || px(layout.get().bounds[0] - if column { pad } else { 0.0 }))
        .top(move || px(layout.get().bounds[1] - if column { 0.0 } else { pad }))
        .w(move || px(grip().0))
        .h(move || px(grip().1))
        .on_press(move |event: &nsh_core::element::PressEvent| {
            if event.clicks == 2
                && !blocked.get_untracked()
                && let Some(reset) = &reset
            {
                reset();
            }
        })
        .z_index(4)
        .focusable(true)
        .disabled(move || blocked.get())
        .optional_label(move || Some(label().into()))
        .accessibility_value(move || {
            let lim = limits.get();
            Some(AccessibilityValue {
                min: Some(lim.min() * 100.0),
                max: Some(lim.max() * 100.0),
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
                .map(|handle| match (gutter, axis) {
                    (false, Axis::Horizontal) => handle.left(px(0.0)).w(move || px(grip().0)),
                    (false, Axis::Vertical) => handle.top(px(0.0)).h(move || px(grip().1)),
                    (true, Axis::Horizontal) => handle.left(px(0.0)).w(move || px(grip().0)),
                    (true, Axis::Vertical) => handle.top(px(0.0)).h(move || px(grip().1)),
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
