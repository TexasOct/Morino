//! Shared Dock pane card: one focusable leaf, its header strip and its bodies.
use nsh_core::prelude::*;
use octarium_ui_theme::style::{self, ColorRole, dimension};

/// What a pane card asks of the window that hosts it. Every slot is built by
/// the host; the card owns the frame, the header border and focus routing.
pub trait DockCardHost: Clone + 'static {
    /// Records the focusable element that owns this leaf.
    fn focus(&self, element: ElementRef);
    /// Marks this leaf active when its card receives focus.
    fn activate(&self);

    fn chrome(&self) -> Memo<bool>;
    fn interactive(&self) -> Memo<bool>;
    /// Hides the header while a compact editor fills the tile.
    fn header_hidden(&self) -> Memo<bool>;

    /// Leading header slot; an absent back control renders an empty element.
    fn back(&self) -> AnyElement;
    fn header(&self) -> AnyElement;
    fn bodies(&self) -> AnyElement;
    /// Fallback surface shown when the leaf has no body and no native host.
    fn fallback(&self) -> AnyElement;
    fn fallback_hidden(&self) -> Memo<bool>;
}

pub fn card<H: DockCardHost>(host: H) -> impl IntoElement {
    let focus = element_ref();
    host.focus(focus);
    let interactive = host.interactive();
    focus.on_focus_in({
        let activate = host.clone();
        move || {
            if interactive.get_untracked() {
                activate.activate();
            }
        }
    });
    let chrome = host.chrome();
    let header_hidden = host.header_hidden();
    let back = host.back();
    let interactive = host.interactive();
    view()
        .focusable(move || interactive.get())
        .style_when(move || !chrome.get(), |s| s.hidden())
        .element_ref(&focus)
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        // The workspace frame paints one reading background across all splits.
        .overflow_hidden()
        .child(
            view()
                .flex_row()
                .items_center()
                .test_id("workspace-pane-header")
                .style_when(move || header_hidden.get(), |s| s.hidden())
                .w_full()
                .flex_none()
                .pointer_events(move || {
                    if interactive.get() {
                        PointerEvents::Auto
                    } else {
                        PointerEvents::None
                    }
                })
                .border_b(px(dimension::BORDER))
                .border_color(style::color(ColorRole::SoftBorder))
                .child(back)
                .child(view().flex_1().min_w(px(0.0)).child(host.header())),
        )
        .child(host.bodies())
        .child({
            let hidden = host.fallback_hidden();
            view()
                .flex_1()
                .min_h(px(0.0))
                .style_when(move || hidden.get(), |s| s.hidden())
                .child(host.fallback())
        })
}
