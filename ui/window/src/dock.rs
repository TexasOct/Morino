//! Shared Dock frame and body geometry.
use nsh_core::prelude::*;
use octarium_ui_theme::style::{self, ModernStyled, dimension};

pub mod body;
pub mod card;
pub mod drag;
pub mod marks;
pub mod menu;
pub mod projection;
pub mod retained;
pub mod schema;
pub mod splitter;
pub mod tabs;
pub mod tiling;

#[cfg(test)]
mod tests;

/// Mount each retained tile once per key. A missing rectangle parks the tile
/// without removing its children from the flat list.
pub fn retained_tiles<K>(
    keys: impl Fn() -> Vec<K> + 'static,
    bounds: impl Fn(K) -> Memo<Option<[f32; 4]>> + 'static,
    mount: impl Fn(K) -> AnyElement + 'static,
) -> AnyElement
where
    K: Copy + Eq + std::hash::Hash + 'static,
{
    each(
        keys,
        |key| *key,
        move |key, _| {
            let key = key.get_untracked();
            let rect = bounds(key);
            view()
                .absolute()
                .left(move || px(rect.get().unwrap_or_default()[0]))
                .top(move || px(rect.get().unwrap_or_default()[1]))
                .w(move || px(rect.get().unwrap_or_default()[2]))
                .h(move || px(rect.get().unwrap_or_default()[3]))
                .style_when(move || rect.get().is_none(), |style| style.hidden())
                .child(mount(key))
        },
    )
}

/// Body coordinates in the order x, y, width, height.
pub fn body_bounds([x, y, width, height]: [f32; 4]) -> [f32; 4] {
    [
        x,
        y + dimension::PANE_HEADER,
        width.max(0.0),
        (height - dimension::PANE_HEADER).max(0.0),
    ]
}

/// Position a retained body under the Dock header and hide it when parked.
pub fn retained_tile_body(
    element: &ElementRef,
    bounds: impl Fn() -> [f32; 4] + 'static,
    visible: impl Fn() -> bool + 'static,
) -> View {
    retained_tile_body_with_header(element, bounds, || true, visible)
}

/// Position a retained body inside a tile, reserving the Dock header only while
/// `header_visible` holds so compact file screens can fill the full tile.
pub fn retained_tile_body_with_header(
    element: &ElementRef,
    bounds: impl Fn() -> [f32; 4] + 'static,
    header_visible: impl Fn() -> bool + 'static,
    visible: impl Fn() -> bool + 'static,
) -> View {
    let bounds = std::rc::Rc::new(move || {
        let rect = bounds();
        if header_visible() {
            body_bounds(rect)
        } else {
            [rect[0], rect[1], rect[2].max(0.0), rect[3].max(0.0)]
        }
    });
    let x = bounds.clone();
    let y = bounds.clone();
    let width = bounds.clone();
    view()
        .element_ref(element)
        .absolute()
        .z_index(1)
        .overflow_hidden()
        .left(move || px(x()[0]))
        .top(move || px(y()[1]))
        .w(move || px(width()[2]))
        .h(move || px(bounds()[3]))
        .style_when(move || !visible(), |style| style.hidden())
}

/// One border and unchanged outer radius for the tiles and docked inspector.
/// All retained native bodies are descendants, so this clips their outer corners too.
pub fn frame(compact: Memo<bool>) -> View {
    view()
        .relative()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .modern_card()
        .style_when(
            move || compact.get(),
            |s| s.rounded(px(0.0)).border(px(0.0)),
        )
}

pub fn frame_scoped(compact: Memo<bool>, child: impl Fn() -> AnyElement + 'static) -> View {
    let frame_ref = element_ref();
    frame(compact)
        .element_ref(&frame_ref)
        .child(octarium_ui_theme::native::clip_scope(
            frame_ref,
            move || {
                if compact.get() {
                    0.0
                } else {
                    style::shape::CARD
                }
            },
            child,
        ))
}
