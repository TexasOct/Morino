//! Flat retained tile projection and native BSP boundary handles.
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_window::dock::{
    splitter::{SplitterLayout, splitter},
    tiling::{Axis, Projection, Rect},
};

use crate::nsh::window::ViewState;

/// Window resize is a projection, but must not hide/reparent any marked host.
/// Cache only the last admitted rectangles; the desktop tree is never rewritten.
pub(crate) fn projection(
    state: ViewState,
    size: Signal<(f32, f32)>,
    gap: Memo<f32>,
    minimum: f32,
) -> Memo<Projection> {
    let admitted = std::cell::RefCell::new(None::<Projection>);
    computed(move || {
        let blocked = state.navigation_blocked();
        let next = state.topology.with(|tree| {
            let (width, height) = size.get();
            let active = tree.active();
            if state.maximized_leaf.get() == Some(active) {
                let id = active;
                Projection {
                    leaves: vec![(
                        id,
                        Rect {
                            x: 0.0,
                            y: 0.0,
                            width,
                            height,
                        },
                    )],
                    boundaries: vec![],
                }
            } else {
                tree.display(width, height, gap.get(), minimum)
            }
        });
        let mut previous = admitted.borrow_mut();
        if blocked && let Some(previous) = previous.as_ref() {
            return previous.clone();
        }
        *previous = Some(next.clone());
        next
    })
}

pub(crate) fn rectangle(
    projection: Memo<Projection>,
    id: octarium_ui_window::dock::tiling::LeafId,
) -> Memo<Option<Rect>> {
    computed(move || {
        projection.with(|p| {
            p.leaves
                .iter()
                .find(|(leaf, _)| *leaf == id)
                .map(|(_, rect)| *rect)
        })
    })
}

/// A single flat keyed list, shared by the App and the mounted regression.
/// Retiring a leaf hides it; only window teardown disposes its native custody.
pub(crate) fn retained(
    state: ViewState,
    projection: Memo<Projection>,
    body: impl Fn(ViewState) -> AnyElement + 'static,
) -> impl IntoElement {
    let registry = state.clone();
    octarium_ui_window::dock::retained_tiles(
        move || registry.retained_leaf_ids(),
        move |id| {
            let rect = rectangle(projection, id);
            computed(move || {
                rect.get()
                    .map(|rect| [rect.x, rect.y, rect.width, rect.height])
            })
        },
        move |id| body(state.for_leaf(id.0)),
    )
}

pub(crate) fn handles(
    state: ViewState,
    projection: Memo<Projection>,
    gap: Memo<f32>,
    copy: ReadSignal<std::rc::Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    each(
        move || projection.get().boundaries,
        |boundary| boundary.id,
        move |boundary, _| {
            let split = boundary.get_untracked();
            let axis = match split.axis {
                Axis::Horizontal => nsh_core::geometry::Axis::Horizontal,
                Axis::Vertical => nsh_core::geometry::Axis::Vertical,
            };
            let layout = computed(move || {
                let b = boundary.get();
                let available = match b.axis {
                    Axis::Horizontal => b.parent.width,
                    Axis::Vertical => b.parent.height,
                } - gap.get();
                SplitterLayout {
                    bounds: [b.rect.x, b.rect.y, b.rect.width, b.rect.height],
                    ratio: b.ratio,
                    available,
                }
            });
            let tree = state.topology;
            let guard = state.clone();
            splitter(
                axis,
                layout,
                computed(move || guard.navigation_blocked()),
                move || copy.with(|i18n| i18n.borrow_mut().tr(MessageId::WorkspaceResizePane, &[])),
                move |ratio| tree.update(|tree| tree.resize(split.id, ratio)),
            )
        },
    )
}

#[cfg(test)]
mod tests;
