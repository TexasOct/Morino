//! Phase B split positions use the measured tile, never the host window.
use nsh_core::{geometry::Axis, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_surface::frame::{SplitterLayout, hairline_splitter};

use super::{TileContext, tr};
use crate::pane::GitPaneState;

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Branches,
    Files,
    Details,
    Diff,
}

impl Edge {
    fn preference(self, state: &mut GitPaneState) -> &mut Option<f32> {
        match self {
            Self::Branches => &mut state.branch_rail_width,
            Self::Files => &mut state.inspector_width,
            Self::Details => &mut state.details_height,
            Self::Diff => &mut state.diff_height,
        }
    }

    fn extent(self, total: f32, preferred: Option<f32>, files: f32) -> f32 {
        let (default, min, max) = match self {
            Self::Branches => (
                (total * 0.165).max(208.),
                182.,
                (total - files - 478.).min(340.),
            ),
            Self::Files => ((total * 0.245).max(310.), 282., (total * 0.4).min(510.)),
            Self::Details => (total * 0.38, 236., total - 152.),
            Self::Diff => (total * 0.44, 96., total - 144.),
        };
        let max = max.max(0.);
        preferred.unwrap_or(default).max(min).min(max)
    }
}

pub(super) fn measure() -> Signal<Size<Points>> {
    signal(Size::new(Points(0.), Points(0.)))
}

pub(super) fn record(size: Signal<Size<Points>>) -> impl Fn(&Bounds<Points>) {
    move |frame| {
        if size.get_untracked() != frame.size {
            size.set(frame.size);
        }
    }
}

pub(super) fn divider(
    ctx: &TileContext,
    size: Signal<Size<Points>>,
    edge: Edge,
    visible: Memo<bool>,
    files: Option<Memo<f32>>,
) -> (Memo<f32>, AnyElement) {
    let horizontal = matches!(edge, Edge::Branches | Edge::Files);
    let leading = matches!(edge, Edge::Branches);
    let axis = if horizontal {
        Axis::Horizontal
    } else {
        Axis::Vertical
    };
    let total = move || {
        if horizontal {
            size.get().width.0
        } else {
            size.get().height.0
        }
    };
    let pane = ctx.pane.clone();
    let extent = computed(move || {
        if !visible.get() {
            return 0.;
        }
        edge.extent(
            total(),
            *edge.preference(&mut pane.state()),
            files.map_or(0., |w| w.get()),
        )
    });
    let layout = computed(move || {
        let available = total();
        let position = if leading {
            extent.get()
        } else {
            available - extent.get()
        };
        // hairline_splitter adds two points on each side of these bounds.
        let bounds = if horizontal {
            [position - 2., 0., 4., size.get().height.0]
        } else {
            [0., position - 1.5, size.get().width.0, 3.]
        };
        SplitterLayout {
            bounds,
            ratio: position / available.max(1.),
            available,
        }
    });
    let pane = ctx.pane.clone();
    let blocked = ctx.composing;
    let copy = ctx.copy;
    let grip = when(
        move || visible.get() && extent.get() > 0.,
        move || {
            let reset = pane.clone();
            let drag = pane.clone();
            hairline_splitter(
                axis,
                layout,
                blocked,
                move || tr(copy, MessageId::WorkspaceResizePane),
                move || reset.update(|state| *edge.preference(state) = None),
                move |ratio| {
                    let total = layout.get_untracked().available;
                    let requested = total * if leading { ratio } else { 1. - ratio };
                    let value = edge.extent(
                        total,
                        Some(requested),
                        files.map_or(0., |w| w.get_untracked()),
                    );
                    drag.update(|state| *edge.preference(state) = Some(value));
                },
            )
        },
    );
    (extent, grip.into_element())
}
