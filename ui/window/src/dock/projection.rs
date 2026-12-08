//! Dock projection, retained tiles, and splitter handles.
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;

use super::{
    splitter::{SplitterLayout, splitter},
    tiling::{Axis, LeafId, Projection, Rect, Tiling},
};

/// Window facts needed by the shared Dock geometry.
pub trait DockProjectionHost: Clone + 'static {
    fn dock_navigation_blocked(&self) -> bool;
    fn dock_topology(&self) -> Signal<Tiling>;
    fn dock_maximized_leaf(&self) -> Signal<Option<LeafId>>;
    fn dock_retained_leaf_ids(&self) -> Vec<LeafId>;
    fn dock_leaf(&self, id: LeafId) -> Self;
}

/// Window resize is a projection, but must not hide or reparent any marked host.
pub fn projection<H: DockProjectionHost>(
    state: H,
    size: Signal<(f32, f32)>,
    gap: Memo<f32>,
    minimum: f32,
) -> Memo<Projection> {
    let admitted = std::cell::RefCell::new(None::<Projection>);
    computed(move || {
        let blocked = state.dock_navigation_blocked();
        let next = state.dock_topology().with(|tree| {
            let (width, height) = size.get();
            let active = tree.active();
            if state.dock_maximized_leaf().get() == Some(active) {
                Projection {
                    leaves: vec![(
                        active,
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

pub fn rectangle(projection: Memo<Projection>, id: LeafId) -> Memo<Option<Rect>> {
    computed(move || {
        projection.with(|projection| {
            projection
                .leaves
                .iter()
                .find(|(leaf, _)| *leaf == id)
                .map(|(_, rect)| *rect)
        })
    })
}

/// Mount each retained tile once per leaf. A missing rectangle parks its body.
pub fn retained<H: DockProjectionHost>(
    state: H,
    projection: Memo<Projection>,
    body: impl Fn(H) -> AnyElement + 'static,
) -> impl IntoElement {
    let registry = state.clone();
    super::retained_tiles(
        move || registry.dock_retained_leaf_ids(),
        move |id| {
            let rect = rectangle(projection, id);
            computed(move || {
                rect.get()
                    .map(|rect| [rect.x, rect.y, rect.width, rect.height])
            })
        },
        move |id| body(state.dock_leaf(id)),
    )
}

/// Render native splitter handles over the flat retained tile list.
pub fn handles<H: DockProjectionHost>(
    state: H,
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
                let boundary = boundary.get();
                let available = match boundary.axis {
                    Axis::Horizontal => boundary.parent.width,
                    Axis::Vertical => boundary.parent.height,
                } - gap.get();
                SplitterLayout {
                    bounds: [
                        boundary.rect.x,
                        boundary.rect.y,
                        boundary.rect.width,
                        boundary.rect.height,
                    ],
                    ratio: boundary.ratio,
                    available,
                }
            });
            let topology = state.dock_topology();
            let guard = state.clone();
            splitter(
                axis,
                layout,
                computed(move || guard.dock_navigation_blocked()),
                move || copy.with(|i18n| i18n.borrow_mut().tr(MessageId::WorkspaceResizePane, &[])),
                move |ratio| topology.update(|tree| tree.resize(split.id, ratio)),
            )
        },
    )
}
