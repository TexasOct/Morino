//! Drawer gesture state is presentation only: live widths never replace a
//! retained preference merely because the window becomes smaller.
use nsh_base::{HandleEdge, ResizeHandleState, resize_handle};
use nsh_core::{AccessibilityActionDef, AccessibilityValue, prelude::*};
use octarium_ui_theme::style::{self, ColorRole, dimension};

use crate::window::resize::ResizeLimits;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ResizeState {
    desired: Option<f32>,
    origin: Option<f32>,
    live: Option<f32>,
}

impl ResizeState {
    /// Start with a retained preferred width, before any drag begins.
    pub fn with_width(width: f32) -> Self {
        Self {
            desired: width.is_finite().then_some(width),
            ..Self::default()
        }
    }

    /// Preferred width including any live preview, before host layout constraints.
    pub fn wanted(&self) -> Option<f32> {
        self.live.or(self.desired)
    }

    fn begin(&mut self, current: f32) {
        if current.is_finite() {
            self.origin = Some(current);
            self.live = Some(current);
        }
    }

    fn moved(&mut self, offset: f32, side: DrawerSide, limits: ResizeLimits) {
        if let Some(origin) = self.origin.filter(|_| offset.is_finite()) {
            self.live = Some(limits.clamp(origin + offset * side.direction()));
        }
    }

    fn finish(&mut self, offset: f32, side: DrawerSide, limits: ResizeLimits, allowed: bool) {
        if allowed {
            self.moved(offset, side, limits);
        }
        if self.origin.take().is_some() {
            self.desired = self.live.take();
        }
    }

    fn step(&mut self, current: f32, delta: f32, limits: ResizeLimits) {
        if self.origin.is_none() && current.is_finite() {
            self.desired = Some(limits.clamp(current + delta));
        }
    }
}

impl DrawerSide {
    fn direction(self) -> f32 {
        match self {
            Self::Left => 1.0,
            Self::Right => -1.0,
        }
    }
}

/// Mount the grip in the drawer's positioned parent. Keep the state in the host
/// scope to share a preferred width across mounts. `width` is the displayed
/// width; `limits` describe the permitted preferred widths.
pub fn resize_grip(
    side: DrawerSide,
    resize: Signal<ResizeState>,
    width: Memo<f32>,
    limits: ResizeLimits,
    disabled: Memo<bool>,
    label: impl Fn() -> String + 'static,
) -> impl IntoElement {
    resize_grip_with_edge(side, resize, width, limits, disabled, label, None)
}

/// Report the interaction to a host that paints the long edge separately.
/// The pointer band, thumb and accessibility behavior remain on the drawer.
pub fn resize_grip_with_edge(
    side: DrawerSide,
    resize: Signal<ResizeState>,
    width: Memo<f32>,
    limits: ResizeLimits,
    disabled: Memo<bool>,
    label: impl Fn() -> String + 'static,
    edge_interaction: Option<Signal<ResizeHandleState>>,
) -> impl IntoElement {
    let edge = match side {
        DrawerSide::Left => HandleEdge::Trailing,
        DrawerSide::Right => HandleEdge::Leading,
    };
    let interaction = signal(ResizeHandleState::Idle);
    let dragging = move || resize.with(|state| state.origin.is_some());
    let highlighted = move || !disabled.get() && interaction.get() != ResizeHandleState::Idle;
    let long_edge = edge_interaction.is_none();
    style::resize_target()
        .disabled_style(|s| s.opacity(1.0))
        .group_named("drawer-resize")
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .z_index(4)
        .w(px(dimension::DRAWER_RESIZE_TARGET))
        .map(move |view| match side {
            DrawerSide::Left => view.right(px(0.0)),
            DrawerSide::Right => view.left(px(0.0)),
        })
        .disabled(move || disabled.get())
        .optional_label(move || Some(label().into()))
        .accessibility_value(move || {
            Some(AccessibilityValue {
                min: Some(limits.min()),
                max: Some(limits.max()),
                now: Some(width.get()),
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
        .on_accessibility_action(move |action: &str| {
            if disabled.get_untracked() {
                return;
            }
            let delta = match action {
                "increment" => dimension::RESIZE_STEP,
                "decrement" => -dimension::RESIZE_STEP,
                _ => return,
            };
            resize.update(|resize| resize.step(width.get_untracked(), delta, limits));
        })
        .child(
            view()
                .w_full()
                .h_full()
                .accessibility_elements_hidden(true)
                .child(
                    resize_handle()
                        .edge(edge)
                        .w(px(dimension::DRAWER_RESIZE_TARGET))
                        .child(
                            view()
                                .pointer_events(PointerEvents::None)
                                .relative()
                                .w_full()
                                .h_full()
                                .justify_center()
                                .map(move |view| match side {
                                    DrawerSide::Left => view.items_end().pr(px(2.0)),
                                    DrawerSide::Right => view.items_start().pl(px(2.0)),
                                })
                                .child(
                                    view()
                                        .style_when(move || !long_edge, |s| s.hidden())
                                        .absolute()
                                        .top(px(0.0))
                                        .bottom(px(0.0))
                                        .w(px(1.5))
                                        .map(move |view| match side {
                                            DrawerSide::Left => view.right(px(0.0)),
                                            DrawerSide::Right => view.left(px(0.0)),
                                        })
                                        .bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
                                        .style_when(highlighted, |s| {
                                            s.bg(style::tint(ColorRole::Accent, 0.36))
                                        })
                                        .style_when(dragging, |s| {
                                            s.w(px(2.0)).bg(style::color(ColorRole::Accent))
                                        }),
                                )
                                .child(
                                    view()
                                        .w(px(2.0))
                                        .h(px(24.0))
                                        .rounded_full()
                                        .bg(style::tint(ColorRole::Text, 0.14))
                                        .style_when(highlighted, |s| {
                                            s.w(px(3.0))
                                                .h(px(32.0))
                                                .bg(style::tint(ColorRole::Text, 0.45))
                                        })
                                        .style_when(dragging, |s| {
                                            s.w(px(3.5))
                                                .h(px(40.0))
                                                .bg(style::color(ColorRole::Accent))
                                        })
                                        .group_focus_visible_named("drawer-resize", |s| {
                                            s.bg(style::color(ColorRole::Focus))
                                                .outline(px(dimension::BORDER))
                                                .outline_offset(px(1.0))
                                                .outline_color(style::color(ColorRole::Focus))
                                        }),
                                ),
                        )
                        .disabled(move || disabled.get())
                        .on_state_change(move |state: &ResizeHandleState| {
                            interaction.set(*state);
                            if let Some(edge) = edge_interaction {
                                edge.set(*state);
                            }
                        })
                        .on_drag_start(move || {
                            if !disabled.get_untracked() {
                                resize.update(|resize| resize.begin(width.get_untracked()));
                            }
                        })
                        .on_drag_move(move |offset: &Points| {
                            if !disabled.get_untracked() {
                                resize.update(|resize| resize.moved(offset.0, side, limits));
                            }
                        })
                        .on_drag_end(move |offset: &Points| {
                            let allowed = !disabled.get_untracked();
                            resize.update(|resize| resize.finish(offset.0, side, limits, allowed));
                        }),
                ),
        )
}
