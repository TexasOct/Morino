//! Client adapter from native Dock input to the pane placement transaction.
#[cfg(test)]
mod tests;
use std::{cell::RefCell, rc::Rc};

use nsh_core::{keymap::When, prelude::*};
use octarium_ui_theme::style::{self, ColorRole, dimension, shape};
use octarium_ui_window::dock::{
    drag::{DragSession, MeasuredTabs, TabDrag},
    tiling::{Edge, LeafId, Projection, Rect},
};
pub(super) use octarium_ui_window::drag::{DragPreview as Preview, Geometry};

use crate::nsh::window::drag::{Capture, ViewState};
use octarium_ui_window::plugin::TabItem;

#[derive(Clone, Copy)]
struct Surface {
    root: ElementRef,
    projection: Memo<Projection>,
    gap: Memo<f32>,
    size: ReadSignal<(f32, f32)>,
}

#[derive(Clone)]
pub(crate) struct Coordinator {
    surface: Rc<RefCell<Option<Surface>>>,
    gesture: TabDrag<LeafId, TabItem, Preview>,
}

impl Coordinator {
    pub(crate) fn new() -> Self {
        Self {
            surface: Rc::default(),
            gesture: TabDrag::new(),
        }
    }

    /// The mounted tab may be absent while an animated menu or a close
    /// transaction still refers to it; callers must not assume a focus target.
    pub(crate) fn tab_ref(&self, leaf: LeafId, item: Option<&TabItem>) -> Option<ElementRef> {
        self.gesture.tab_ref(&leaf, item?)
    }
    pub(crate) fn register_tab(&self, leaf: LeafId, item: TabItem, element: ElementRef) {
        self.gesture.register_tab(leaf, item, element);
    }

    pub(super) fn geometry(&self) -> Option<Geometry> {
        let surface = (*self.surface.borrow())?;
        Some(Geometry {
            projection: surface.projection.get(),
            size: surface.size.get(),
            gap: surface.gap.get(),
        })
    }

    pub(crate) fn cancel(&self) {
        self.gesture.cancel();
    }

    fn begin(
        &self,
        state: &ViewState,
        item: Option<TabItem>,
    ) -> Option<(ElementRef, DragSession<LeafId, TabItem, Preview>)> {
        let probe = std::env::var_os("OCTARIUM_DROP_PROBE").is_some();
        let capture = match item {
            Some(item) => state.capture_tab_drag(item),
            None => state.capture_pane_drag(),
        };
        if probe {
            eprintln!("gesture begin: capture={}", capture.is_some());
        }
        let capture = capture?;
        let surface = (*self.surface.borrow())?;
        if probe {
            eprintln!("gesture begin: geometry={}", capture.geometry.is_some());
        }
        if !capture
            .geometry
            .as_ref()?
            .projection
            .leaves
            .iter()
            .any(|(id, _)| *id == capture.source)
        {
            return None;
        }
        let capture = Rc::new(capture);
        let freshness_state = state.clone();
        let fresh = capture.clone();
        let decision = capture.clone();
        let commit_state = state.clone();
        Some((
            surface.root,
            DragSession::new(
                move || freshness_state.drag_fresh(&fresh),
                move |at, tabs| target_at(&decision, at, tabs),
                move |preview: Preview| {
                    commit_state.drop_tab_to(&capture, preview.target, preview.edge, preview.index);
                },
            ),
        ))
    }
}

/// Edges split; the centre merges. Header drops insert in tab order.
/// Outside drops cancel. All edge previews share the commit size admission.
fn target_at(
    capture: &Capture,
    at: (f32, f32),
    bounds: &MeasuredTabs<LeafId, TabItem>,
) -> Option<Preview> {
    let geometry = capture.geometry.as_ref()?;
    for (target, rect) in &geometry.projection.leaves {
        if at.0 < rect.x
            || at.0 > rect.x + rect.width
            || at.1 < rect.y
            || at.1 > rect.y + rect.height
        {
            continue;
        }
        if at.1 < rect.y + dimension::PANE_HEADER {
            let items = &capture
                .placements
                .destinations
                .get(&(capture.workspace.clone(), *target))?
                .items;
            capture.item.as_ref()?;
            let insertion = bounds.insertion_at(target, items, at.0)?;
            return Some(Preview {
                target: *target,
                edge: None,
                index: Some(insertion.index),
                rect: Rect {
                    x: insertion.marker,
                    y: rect.y + dimension::TAB_INSET_Y,
                    width: 2.0,
                    height: dimension::PANE_HEADER - 2.0 * dimension::TAB_INSET_Y,
                },
            });
        }
        let content = Rect {
            y: rect.y + dimension::PANE_HEADER,
            height: (rect.height - dimension::PANE_HEADER).max(0.0),
            ..*rect
        };
        let (x, y) = (at.0 - content.x, at.1 - content.y);
        if x < 0.0
            || y < 0.0
            || x > content.width
            || y > content.height
            || content.width <= 0.0
            || content.height <= 0.0
        {
            continue;
        }
        let distances = [
            (x / content.width, Edge::Left),
            ((content.width - x) / content.width, Edge::Right),
            (y / content.height, Edge::Top),
            ((content.height - y) / content.height, Edge::Bottom),
        ];
        let (distance, edge) = distances.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
        if distance > 0.25 {
            return (capture.item.is_some() && *target != capture.source).then_some(Preview {
                target: *target,
                edge: None,
                index: None,
                rect: content,
            });
        }
        return geometry.preview(capture, *target, edge);
    }
    None
}

/// The close button is a sibling; it never inherits this move claim.
pub(crate) fn tab(
    state: ViewState,
    interactive: Memo<bool>,
    item: impl Fn() -> TabItem + 'static,
    button: nsh_base::ButtonElement,
) -> impl IntoElement {
    claimed(
        state,
        move || interactive.get_untracked(),
        move || Some(item()),
        button,
    )
    .min_w(px(0.0))
    .flex_shrink(1.0)
}

pub(crate) fn pane_grip(state: ViewState, button: nsh_base::ButtonElement) -> impl IntoElement {
    claimed(state, || true, || None, button)
}

fn claimed(
    state: ViewState,
    interactive: impl Fn() -> bool + 'static,
    item: impl Fn() -> Option<TabItem> + 'static,
    button: nsh_base::ButtonElement,
) -> nsh_core::element::View {
    let claim = state.clone();
    let gesture = state.dock_drag.gesture.clone();
    gesture.trigger(
        button,
        move || {
            interactive()
                && !claim.navigation_blocked()
                && claim.closes.with_untracked(|q| q.requests.is_empty())
        },
        move || state.dock_drag.begin(&state, item()),
    )
}

pub(crate) fn overlay(
    state: ViewState,
    root: ElementRef,
    projection: Memo<Projection>,
    gap: Memo<f32>,
    size: ReadSignal<(f32, f32)>,
) -> nsh_core::element::View {
    *state.dock_drag.surface.borrow_mut() = Some(Surface {
        root,
        projection,
        gap,
        size,
    });
    let released = state.dock_drag.clone();
    cleanup(move || {
        released.cancel();
        released.surface.borrow_mut().take();
    });
    let gesture = state.dock_drag.gesture.clone();
    let active = gesture.active();
    let preview = gesture.preview();
    let cancel = gesture.clone();
    effect(move || {
        if active.get() {
            // Observe the client freshness predicates for this exact capture,
            // even if the pointer stops moving while waiting for measurements.
            gesture.refresh();
        }
    });
    effect(move || {
        if active.get() {
            let cancel = cancel.clone();
            on_key_with(
                "escape",
                KeyOptions {
                    when: When::Always,
                    ..Default::default()
                },
                move |_| cancel.cancel(),
            );
        }
    });
    view()
        .test_id("dock-drop-preview-layer")
        .absolute()
        .inset(px(0.0))
        .z_index(6)
        .pointer_events(nsh_core::PointerEvents::None)
        .child(when(
            move || preview.get().is_some(),
            move || {
                view()
                    .element_ref(&octarium_ui_theme::occlusion::region(|| true))
                    .absolute()
                    .left(move || px(preview.get().map_or(0.0, |p| p.rect.x)))
                    .top(move || px(preview.get().map_or(0.0, |p| p.rect.y)))
                    .w(move || px(preview.get().map_or(0.0, |p| p.rect.width)))
                    .h(move || px(preview.get().map_or(0.0, |p| p.rect.height)))
                    .rounded(px(shape::TAB))
                    .bg(style::color(ColorRole::Raised))
                    .opacity(0.65)
                    .border(px(1.0))
                    .border_color(style::color(ColorRole::Accent))
            },
        ))
}
